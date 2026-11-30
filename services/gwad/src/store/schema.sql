CREATE SCHEMA IF NOT EXISTS gwad;

-- A principal and its exact external binding survive deprovisioning and label changes.
CREATE TABLE IF NOT EXISTS gwad.principals (
    employee text COLLATE "C" PRIMARY KEY,
    label text NOT NULL CHECK (octet_length(label) BETWEEN 1 AND 128 AND btrim(label) <> '' AND label !~ '[[:cntrl:]]'),
    issuer text COLLATE "C",
    subject text COLLATE "C",
    CHECK ((issuer IS NULL) = (subject IS NULL)),
    UNIQUE (issuer, subject)
);
INSERT INTO gwad.principals(employee,label) VALUES('local-cli','local-cli') ON CONFLICT DO NOTHING;

CREATE TABLE IF NOT EXISTS gwad.gateways (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    recipient bytea NOT NULL UNIQUE CHECK (octet_length(recipient) = 9),
    current_revision bigint,
    name_key text COLLATE "C" NOT NULL DEFAULT '',
    last_second bigint
);

CREATE TABLE IF NOT EXISTS gwad.inventory_receipts (
    request_id text PRIMARY KEY CHECK (request_id ~ '^[a-zA-Z0-9._-]{1,128}$'),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    actor text NOT NULL REFERENCES gwad.principals,
    reason text NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 256 AND btrim(reason) <> '' AND reason !~ '[[:cntrl:]]'),
    applied_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    changes jsonb NOT NULL CHECK (jsonb_typeof(changes) = 'array')
);

CREATE TABLE IF NOT EXISTS gwad.gateway_revisions (
    gateway_id bigint NOT NULL REFERENCES gwad.gateways,
    revision bigint NOT NULL CHECK (revision > 0),
    active boolean NOT NULL,
    name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 256),
    bundle text NOT NULL,
    callback text NOT NULL,
    wakeup text NOT NULL,
    peer_pin bytea NOT NULL CHECK (octet_length(peer_pin) = 32),
    request_id text NOT NULL REFERENCES gwad.inventory_receipts,
    PRIMARY KEY (gateway_id, revision),
    UNIQUE (gateway_id, revision, peer_pin)
);

DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_constraint
                   WHERE conrelid='gwad.gateways'::regclass AND conname='gateways_current_revision') THEN
        ALTER TABLE gwad.gateways ADD CONSTRAINT gateways_current_revision
            FOREIGN KEY (id,current_revision) REFERENCES gwad.gateway_revisions(gateway_id,revision);
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS gateways_by_name ON gwad.gateways (name_key, recipient);

CREATE TABLE IF NOT EXISTS gwad.jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    created_by text NOT NULL DEFAULT 'local-cli' REFERENCES gwad.principals,
    created_label text NOT NULL DEFAULT 'local-cli',
    replaced_by text REFERENCES gwad.principals,
    replaced_label text,
    -- The submitter's client reference (conventions REF-1); NULL for a successor.
    request_key text COLLATE "C" CHECK (octet_length(request_key) <= 128 AND request_key ~ '^[!-~]([ -~]*[!-~])?$'),
    gateway_id bigint NOT NULL REFERENCES gwad.gateways,
    peer_pin bytea NOT NULL CHECK (octet_length(peer_pin) = 32),
    revision bigint NOT NULL,
    FOREIGN KEY (gateway_id, revision, peer_pin) REFERENCES gwad.gateway_revisions(gateway_id, revision, peer_pin),
    first_utc bigint NOT NULL CHECK (first_utc % 900 = 0 AND first_utc BETWEEN -62167219200 AND 253402298100),
    -- Snapshots taken at submission; a successor inherits both, erasure nulls the metering point.
    client_reference text COLLATE "C",
    metering_point text COLLATE "C",
    erased_at timestamptz,
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','succeeded','meter_unavailable','superseded')),
    successor_id bigint REFERENCES gwad.jobs CHECK (successor_id > id),
    rollover_reason text CHECK (octet_length(rollover_reason) BETWEEN 1 AND 256
        AND btrim(rollover_reason) <> '' AND rollover_reason !~ '[[:cntrl:]]'),
    CHECK ((state = 'superseded') = (replaced_by IS NOT NULL)),
    CHECK ((replaced_by IS NULL) = (replaced_label IS NULL)),
    CHECK ((state = 'superseded') = (successor_id IS NOT NULL)),
    CHECK ((state = 'superseded') = (rollover_reason IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS jobs_by_metering_point ON gwad.jobs (metering_point) WHERE metering_point IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS jobs_submission_key ON gwad.jobs(created_by,request_key);

CREATE UNIQUE INDEX IF NOT EXISTS jobs_successor_idx
    ON gwad.jobs (successor_id) WHERE successor_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS jobs_queue_state ON gwad.jobs (state, id DESC);
CREATE INDEX IF NOT EXISTS jobs_queue_gateway ON gwad.jobs (gateway_id, id DESC);
CREATE INDEX IF NOT EXISTS jobs_queue_pin ON gwad.jobs (gateway_id, peer_pin, state, id DESC);

CREATE TABLE IF NOT EXISTS gwad.records (
    job_id bigint NOT NULL REFERENCES gwad.jobs,
    reference_utc bigint NOT NULL CHECK (reference_utc % 900 = 0),
    measured_utc bigint NOT NULL,
    coefficient numeric(39,0) NOT NULL CHECK (coefficient BETWEEN
        -170141183460469231731687303715884105728 AND 170141183460469231731687303715884105727),
    scale smallint NOT NULL CHECK (scale BETWEEN -128 AND 127),
    meter_status bigint CHECK (meter_status BETWEEN 0 AND 4294967295),
    PRIMARY KEY (job_id, reference_utc),
    UNIQUE (job_id, measured_utc)
);

CREATE TABLE IF NOT EXISTS gwad.operators (
    employee text PRIMARY KEY REFERENCES gwad.principals,
    issuance_id bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    writable boolean NOT NULL,
    all_gateways boolean NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS gwad.credentials (
    digest bytea PRIMARY KEY CHECK(octet_length(digest)=32),
    employee text NOT NULL REFERENCES gwad.operators ON DELETE CASCADE,
    workforce boolean NOT NULL,
    issued_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp()+interval '8 hours',
    CHECK (expires_at <= issued_at + interval '8 hours')
);
CREATE INDEX IF NOT EXISTS credentials_by_employee ON gwad.credentials(employee, issued_at);
CREATE INDEX IF NOT EXISTS credentials_by_expiry ON gwad.credentials(expires_at);
CREATE TABLE IF NOT EXISTS gwad.login_attempts (
    state_digest bytea PRIMARY KEY CHECK(octet_length(state_digest)=32),
    binding_digest bytea NOT NULL CHECK(octet_length(binding_digest)=32),
    nonce text NOT NULL CHECK(octet_length(nonce) BETWEEN 1 AND 256),
    verifier text NOT NULL CHECK(octet_length(verifier) BETWEEN 43 AND 128),
    destination text NOT NULL CHECK(octet_length(destination) BETWEEN 1 AND 2048),
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp()+interval '5 minutes'
);
CREATE INDEX IF NOT EXISTS login_attempts_expiry ON gwad.login_attempts(expires_at);
CREATE TABLE IF NOT EXISTS gwad.assignments (
    employee text NOT NULL REFERENCES gwad.operators ON DELETE CASCADE,
    recipient bytea NOT NULL CHECK(octet_length(recipient)=9),
    PRIMARY KEY(employee,recipient)
);
-- Filter inventory inside the same statement that reads it, including all-fleet grants.
CREATE OR REPLACE VIEW gwad.visible_recipients AS
    SELECT a.employee, a.recipient, c.digest, o.issuance_id, o.writable FROM gwad.assignments a JOIN gwad.operators o USING (employee) JOIN gwad.credentials c USING(employee)
        WHERE NOT o.all_gateways AND o.expires_at > statement_timestamp() AND c.expires_at > statement_timestamp()
    UNION ALL
    SELECT o.employee, g.recipient, c.digest, o.issuance_id, o.writable FROM gwad.operators o JOIN gwad.credentials c USING(employee) CROSS JOIN gwad.gateways g
        WHERE o.all_gateways AND o.expires_at > statement_timestamp() AND c.expires_at > statement_timestamp();

CREATE TABLE IF NOT EXISTS gwad.dispatch_receipts (
    job_id bigint NOT NULL REFERENCES gwad.jobs,
    number integer NOT NULL CHECK (number > 0),
    employee text NOT NULL REFERENCES gwad.principals,
    employee_label text NOT NULL,
    -- Historical authorization survives deletion of the live grant.
    issuance_id bigint NOT NULL,
    state text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued','running','retry_wait','completed','stopped','closed')),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    accepted_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp() + interval '10 minutes',
    next_eligible_at timestamptz DEFAULT statement_timestamp(),
    last_wakeup bigint,
    reason text CHECK (reason IN ('expired','attempts_exhausted','authority_changed','target_changed',
                                  'external_completion','superseded','delivery_unknown','transport_unavailable')),
    PRIMARY KEY (job_id,number),
    CHECK (expires_at <= accepted_at + interval '10 minutes'),
    CHECK (state NOT IN ('stopped','closed') OR reason IS NOT NULL),
    CHECK ((attempts = 0) = (last_wakeup IS NULL)),
    CHECK (state <> 'queued' OR attempts = 0),
    CHECK (state NOT IN ('running','retry_wait','completed') OR attempts > 0),
    CHECK ((state IN ('queued','running','retry_wait')) = (next_eligible_at IS NOT NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS dispatch_one_open ON gwad.dispatch_receipts (job_id)
    WHERE state IN ('queued','running','retry_wait');
CREATE INDEX IF NOT EXISTS dispatch_due ON gwad.dispatch_receipts (next_eligible_at,job_id,number)
    WHERE state IN ('queued','running','retry_wait');
CREATE INDEX IF NOT EXISTS dispatch_receipts_by_state ON gwad.dispatch_receipts (state,job_id DESC,number DESC);

CREATE TABLE IF NOT EXISTS gwad.dispatch_attempts (
    job_id bigint NOT NULL REFERENCES gwad.jobs,
    wakeup_utc bigint NOT NULL,
    employee text NOT NULL REFERENCES gwad.principals,
    employee_label text NOT NULL,
    receipt_number integer,
    reserved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (job_id, receipt_number) REFERENCES gwad.dispatch_receipts(job_id,number),
    PRIMARY KEY(job_id,wakeup_utc)
);

-- The household behind a gateway: personal data, erased as a whole (033).
CREATE TABLE IF NOT EXISTS gwad.installations (
    gateway_id bigint PRIMARY KEY REFERENCES gwad.gateways,
    metering_point text COLLATE "C" NOT NULL UNIQUE
        CHECK (octet_length(metering_point) BETWEEN 1 AND 160 AND btrim(metering_point) <> '' AND metering_point !~ '[[:cntrl:]]'),
    units text[] COLLATE "C" NOT NULL DEFAULT '{}' CHECK (cardinality(units) <= 16 AND array_position(units, NULL) IS NULL),
    bound_by text NOT NULL REFERENCES gwad.principals,
    bound_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
CREATE INDEX IF NOT EXISTS installations_by_unit ON gwad.installations USING gin (units);

CREATE SEQUENCE IF NOT EXISTS gwad.erasures;

-- Transactional outbox: one row per fact, written with the state it reports.
-- Envelopes are assembled from the service catalogue on the way out.
CREATE TABLE IF NOT EXISTS gwad.outbox (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    id text COLLATE "C" NOT NULL UNIQUE CHECK (id ~ '^[a-z0-9-]+$' AND octet_length(id) <= 256),
    type text COLLATE "C" NOT NULL CHECK (type IN ('de.imsys.gateway.read.completed','de.imsys.gateway.read.failed',
        'de.imsys.gateway.read.superseded','de.imsys.metering-point.erased','de.imsys.erasure.confirmed')),
    partitionkey text COLLATE "C" NOT NULL CHECK (octet_length(partitionkey) BETWEEN 1 AND 200),
    subject text COLLATE "C",
    correlationid text COLLATE "C",
    causationid text COLLATE "C",
    traceparent text COLLATE "C" CHECK (traceparent ~ '^[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$'),
    classification text NOT NULL CHECK (classification IN ('confidential','restricted')),
    data jsonb NOT NULL CHECK (jsonb_typeof(data) = 'object'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS outbox_by_metering_point ON gwad.outbox ((data->>'metering_point'))
    WHERE type LIKE 'de.imsys.gateway.read.%';
CREATE TABLE IF NOT EXISTS gwad.deliveries (
    subscriber text COLLATE "C" NOT NULL CHECK (subscriber ~ '^[a-z0-9-]{1,64}$'),
    seq bigint NOT NULL REFERENCES gwad.outbox ON DELETE CASCADE,
    delivered_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (subscriber, seq)
);
-- Inbound events processed once per (source, id); holds no personal data.
CREATE TABLE IF NOT EXISTS gwad.inbox (
    seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    source text COLLATE "C" NOT NULL CHECK (octet_length(source) BETWEEN 1 AND 2048),
    id text COLLATE "C" NOT NULL CHECK (octet_length(id) BETWEEN 1 AND 256),
    sender text COLLATE "C" NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('anonymised','none-held')),
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (source, id)
);
