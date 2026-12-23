CREATE SCHEMA IF NOT EXISTS gwad;

-- A principal and its exact external binding survive deprovisioning and label changes.
CREATE TABLE IF NOT EXISTS gwad.principals (
    employee text COLLATE "C" PRIMARY KEY,
    label text NOT NULL CHECK (octet_length(label) BETWEEN 1 AND 128 AND btrim(label) <> '' AND label !~ '[[:cntrl:]]'),
    -- A person, or a platform's account (CE-10 authtype user or service_account).
    kind text NOT NULL DEFAULT 'employee' CHECK (kind IN ('employee','service_account')),
    issuer text COLLATE "C",
    subject text COLLATE "C",
    CHECK ((issuer IS NULL) = (subject IS NULL)),
    CHECK (kind = 'employee' OR issuer IS NULL),
    UNIQUE (issuer, subject)
);
INSERT INTO gwad.principals(employee,label) VALUES('local-cli','local-cli') ON CONFLICT DO NOTHING;

-- A platform's OAuth client, bound by an administrator (D-019). The desk stores
-- no secret: the operator's identity provider authenticates the client, and this
-- binding grants it a role. A revoked account keeps its row for attribution.
CREATE TABLE IF NOT EXISTS gwad.accounts (
    name text COLLATE "C" PRIMARY KEY REFERENCES gwad.principals,
    role text NOT NULL CHECK (role IN ('viewer','submitter')),
    issuer text COLLATE "C" NOT NULL CHECK (octet_length(issuer) BETWEEN 9 AND 2048 AND issuer ~ '^https://[!-~]+$'),
    client_id text COLLATE "C" NOT NULL CHECK (octet_length(client_id) <= 256 AND client_id ~ '^[!-~]+$'),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    revoked_at timestamptz,
    UNIQUE (issuer, client_id)
);

CREATE TABLE IF NOT EXISTS gwad.gateways (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    recipient bytea NOT NULL UNIQUE CHECK (octet_length(recipient) = 9),
    current_revision bigint,
    name_key text COLLATE "C" NOT NULL DEFAULT '',
    last_second bigint,
    -- The gateway last answered an order, whatever the answer.
    last_contact timestamptz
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
    -- TR-03109-1 edition. The WAN-API, and with it every order, starts with 2.0.
    tr_edition text NOT NULL CHECK (tr_edition IN ('1.1','2.0')),
    -- The gateway's TR-03109-1 certificate, as the BSI lists it.
    tr_certificate text COLLATE "C" CHECK (tr_certificate ~ '^BSI-K-TR-[0-9]{4}-[0-9]{4}$'),
    -- End of the pinned certificate; TLS refuses the gateway from then on.
    certificate_expires timestamptz NOT NULL,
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
CREATE INDEX IF NOT EXISTS gateways_by_contact ON gwad.gateways (last_contact);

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
    -- What the gateway delivers to its EMT (a past window or the current reading),
    -- what the administrator reads from it, or the power limit it passes on. The consumer log is never an order.
    kind text NOT NULL CHECK (kind IN ('historic','on_demand','state','system_log','calibration_log','limit')),
    first_utc bigint CHECK (first_utc % 900 = 0 AND first_utc BETWEEN -62167219200 AND 253402298100),
    -- Snapshots taken at submission; a successor inherits both, erasure nulls the metering point.
    client_reference text COLLATE "C",
    metering_point text COLLATE "C",
    erased_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    -- When it stopped being pending.
    settled_at timestamptz,
    -- A delivery ends accepted; a read, or a limit the device confirmed, completed.
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','accepted','completed','failed','superseded')),
    CHECK ((kind IN ('historic','on_demand')) = (first_utc IS NOT NULL)),
    CHECK (state <> 'accepted' OR kind IN ('historic','on_demand')),
    CHECK (state <> 'completed' OR kind NOT IN ('historic','on_demand')),
    -- The gateway's cor:error as VENDOR.EVENT.SUB; TST.1.0 means the meter could not be read.
    -- A limit fails with its last log event, or without one when its dispatch stopped.
    refusal text CHECK (refusal ~ '^[A-Za-z0-9]{1,8}\.[0-9]{1,10}\.[0-9]{1,10}$'),
    CHECK (refusal IS NULL OR state = 'failed'),
    CHECK (state <> 'failed' OR refusal IS NOT NULL OR kind = 'limit'),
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

CREATE INDEX IF NOT EXISTS jobs_by_reference ON gwad.jobs (client_reference) WHERE client_reference IS NOT NULL;
CREATE INDEX IF NOT EXISTS jobs_failed ON gwad.jobs (settled_at) WHERE state = 'failed';
CREATE INDEX IF NOT EXISTS jobs_queue_state ON gwad.jobs (state, id DESC);
CREATE INDEX IF NOT EXISTS jobs_queue_gateway ON gwad.jobs (gateway_id, id DESC);
CREATE INDEX IF NOT EXISTS jobs_queue_pin ON gwad.jobs (gateway_id, peer_pin, state, id DESC);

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
                                  'external_completion','superseded','delivery_unknown','transport_unavailable',
                                  'invalid_answer','overtaken')),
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
    -- How a limit reaches the devices: through a control box, or by the gateway
    -- itself, which cannot switch relay contacts. Unset, the site takes no limit.
    control_path text CHECK (control_path IN ('box','direct')),
    relay_contacts boolean NOT NULL DEFAULT false,
    CHECK (control_path IS DISTINCT FROM 'direct' OR NOT relay_contacts),
    -- The plant feeds nothing in since this day, so its production is not limited.
    zero_feed_in_since date,
    bound_by text NOT NULL REFERENCES gwad.principals,
    bound_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
CREATE INDEX IF NOT EXISTS installations_by_unit ON gwad.installations USING gin (units);

-- The power limit an order carries, and the evidence from the gateway's log.
-- Times are the gateway's, in UTC seconds. Erasing the household deletes the row.
CREATE TABLE IF NOT EXISTS gwad.limits (
    job_id bigint PRIMARY KEY REFERENCES gwad.jobs,
    gateway_id bigint NOT NULL REFERENCES gwad.gateways,
    direction text NOT NULL CHECK (direction IN ('consumption','production')),
    -- Both NULL when the order lifts the limit.
    max_watts bigint CHECK (max_watts BETWEEN 0 AND 100000000),
    duration_seconds bigint CHECK (duration_seconds BETWEEN 60 AND 86400 AND duration_seconds % 60 = 0),
    CHECK ((max_watts IS NULL) = (duration_seconds IS NULL)),
    test boolean NOT NULL,
    -- Snapshot of the site's control path at submission.
    control_path text NOT NULL CHECK (control_path IN ('box','direct')),
    -- The first log record that can be this order's evidence, once it may have been sent.
    evidence_from bigint,
    sent_sequence bigint,
    sent_at bigint,
    CHECK ((sent_sequence IS NULL) = (sent_at IS NULL)),
    -- The device's answer; confirmed or refused, as the job's state says.
    answered_sequence bigint CHECK (answered_sequence > sent_sequence),
    answered_at bigint,
    CHECK ((answered_sequence IS NULL) = (answered_at IS NULL)),
    -- Set on confirmation of a limit with a duration.
    ends_at bigint,
    CHECK (ends_at IS NULL OR (answered_at IS NOT NULL AND duration_seconds IS NOT NULL)),
    ended_at bigint CHECK (ended_at <= ends_at),
    end_reason text CHECK (end_reason IN ('expired','replaced','lifted')),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
);
-- One limit holds per gateway and direction.
CREATE UNIQUE INDEX IF NOT EXISTS limits_running ON gwad.limits (gateway_id, direction)
    WHERE ends_at IS NOT NULL AND ended_at IS NULL;
CREATE INDEX IF NOT EXISTS limits_due ON gwad.limits (ends_at) WHERE ends_at IS NOT NULL AND ended_at IS NULL;

-- What a gateway last reported about itself: one state order, all or nothing.
CREATE TABLE IF NOT EXISTS gwad.gateway_state (
    gateway_id bigint PRIMARY KEY REFERENCES gwad.gateways,
    job_id bigint NOT NULL REFERENCES gwad.jobs,
    read_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    state jsonb NOT NULL CHECK (jsonb_typeof(state) = 'object')
);
-- Log entries under the gateway's own numbers; a later fetch only appends.
CREATE TABLE IF NOT EXISTS gwad.gateway_log (
    gateway_id bigint NOT NULL REFERENCES gwad.gateways,
    log text NOT NULL CHECK (log IN ('system','calibration')),
    sequence bigint NOT NULL CHECK (sequence >= 0),
    at bigint NOT NULL,
    code text COLLATE "C" NOT NULL CHECK (code ~ '^[A-Za-z0-9]{1,8}\.[0-9]{1,10}\.[0-9]{1,10}$'),
    repetitions bigint,
    arguments jsonb NOT NULL CHECK (jsonb_typeof(arguments) = 'array'),
    PRIMARY KEY (gateway_id, log, sequence)
);
CREATE TABLE IF NOT EXISTS gwad.alarms (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    gateway_id bigint NOT NULL REFERENCES gwad.gateways,
    source text NOT NULL CHECK (source IN ('clock','system_log','calibration_log')),
    code text COLLATE "C",
    sequence bigint,
    occurred_at bigint NOT NULL,
    raised_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    acknowledged_by text REFERENCES gwad.principals,
    acknowledged_label text,
    acknowledged_at timestamptz,
    -- Erasing the household clears the note, never who acknowledged.
    note text CHECK (octet_length(note) BETWEEN 1 AND 256 AND btrim(note) <> '' AND note !~ '[[:cntrl:]]'),
    CHECK ((source = 'clock') = (code IS NULL)),
    CHECK ((code IS NULL) = (sequence IS NULL)),
    CHECK ((acknowledged_at IS NULL) = (acknowledged_by IS NULL)),
    CHECK ((acknowledged_at IS NULL) = (acknowledged_label IS NULL)),
    CHECK (note IS NULL OR acknowledged_at IS NOT NULL)
);
-- A cause that repeats raises nothing new until someone acknowledges it.
CREATE UNIQUE INDEX IF NOT EXISTS alarms_open ON gwad.alarms (gateway_id, source, (COALESCE(code, '')))
    WHERE acknowledged_at IS NULL;
CREATE INDEX IF NOT EXISTS alarms_by_gateway ON gwad.alarms (gateway_id, id DESC);

-- Transactional outbox: one row per fact, written with the state it reports.
-- Envelopes are assembled from the service catalogue on the way out.
CREATE TABLE IF NOT EXISTS gwad.outbox (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- A UUIDv7, never a counter: a restore rewinds counters, and consumers
    -- deduplicate on source and id, so a reused id would hide a new fact (CE-1).
    id uuid NOT NULL UNIQUE DEFAULT uuidv7(),
    type text COLLATE "C" NOT NULL CHECK (type IN ('de.imsys.gateway.delivery.accepted','de.imsys.gateway.delivery.failed',
        'de.imsys.gateway.delivery.superseded','de.imsys.gateway.alarm.raised','de.imsys.gateway.state.changed',
        'de.imsys.gateway.limit.confirmed','de.imsys.gateway.limit.failed','de.imsys.gateway.limit.ended',
        'de.imsys.gateway.control-path.tested','de.imsys.metering-point.erased','de.imsys.erasure.confirmed')),
    -- Scopes the event feed. An erasure names no gateway: only an all-fleet grant reads it.
    gateway_id bigint REFERENCES gwad.gateways,
    partitionkey text COLLATE "C" NOT NULL CHECK (octet_length(partitionkey) BETWEEN 1 AND 200),
    subject text COLLATE "C",
    correlationid text COLLATE "C",
    causationid text COLLATE "C",
    traceparent text COLLATE "C" CHECK (traceparent ~ '^[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$'),
    classification text NOT NULL CHECK (classification IN ('confidential','restricted')),
    -- Who caused the event (CE-10): an employee, or the sender whose event did.
    authtype text NOT NULL CHECK (authtype IN ('user','service_account','system')),
    authid text COLLATE "C" NOT NULL CHECK (octet_length(authid) BETWEEN 1 AND 200),
    data jsonb NOT NULL CHECK (jsonb_typeof(data) = 'object'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS outbox_by_metering_point ON gwad.outbox ((data->>'metering_point'))
    WHERE data->>'metering_point' IS NOT NULL;
CREATE INDEX IF NOT EXISTS outbox_by_gateway ON gwad.outbox (gateway_id);
-- An order has one outcome. A second one fails its transaction.
CREATE UNIQUE INDEX IF NOT EXISTS outbox_one_outcome ON gwad.outbox ((data->>'order'))
    WHERE type LIKE 'de.imsys.gateway.delivery.%';
CREATE UNIQUE INDEX IF NOT EXISTS outbox_one_limit_outcome ON gwad.outbox ((data->>'order'))
    WHERE type IN ('de.imsys.gateway.limit.confirmed','de.imsys.gateway.limit.failed');
CREATE UNIQUE INDEX IF NOT EXISTS outbox_one_limit_end ON gwad.outbox (type, (data->>'order'))
    WHERE type IN ('de.imsys.gateway.limit.ended','de.imsys.gateway.control-path.tested');
CREATE TABLE IF NOT EXISTS gwad.deliveries (
    subscriber text COLLATE "C" NOT NULL CHECK (subscriber ~ '^[a-z0-9-]{1,64}$'),
    seq bigint NOT NULL REFERENCES gwad.outbox ON DELETE CASCADE,
    delivered_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (subscriber, seq)
);
-- Inbound events processed once per authenticated sender, source and id (CE-1);
-- holds no personal data. The same (source, id) from another sender is a
-- conflict, never a duplicate, so the pair stays unique across senders.
CREATE TABLE IF NOT EXISTS gwad.inbox (
    seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    sender text COLLATE "C" NOT NULL CHECK (sender ~ '^[a-z0-9-]{1,64}$'),
    source text COLLATE "C" NOT NULL CHECK (octet_length(source) BETWEEN 1 AND 2048),
    id text COLLATE "C" NOT NULL CHECK (octet_length(id) BETWEEN 1 AND 256),
    outcome text NOT NULL CHECK (outcome IN ('anonymised','none-held')),
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (sender, source, id),
    UNIQUE (source, id)
);
