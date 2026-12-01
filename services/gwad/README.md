# gwad

`gwad` queues and executes commissioned gateway reads. PostgreSQL stores the gateway recipient, peer certificate fingerprint, requested window, dispatch timestamp and terminal result.

To try the operator desk, run `python3 scripts/run-consoles.py --fleet` from the workspace root. For a standalone installation, initialize a fresh PostgreSQL database, set `GWAD_PROVISIONING` to the trusted local policy, then commission the gateways. The [commissioning walkthrough](../../site/content/guide/services.md#commission-the-gateway) includes a working policy and manifest.

```sh
gwad inventory preview gateways.json > review.json
cat review.json
gwad inventory apply review.json install-01 --reason "Commission lab meters"
gwad inventory receipt install-01
just desk
gwad ui 127.0.0.1:0 --desk web/desk/dist
```

`--desk` serves the built [desk](../../desk/) from that directory; without it the desk serves only the REST API. The files are read once at start, so rebuild and restart to update the desk.

The preview shows the target revision, peer pin and pending-read count. Apply commits the reviewed batch as one transaction. A stale preview or busy gateway leaves the batch unapplied. Retry a lost response with the same request ID. The desk reloads the committed inventory across restarts. Add callback addresses to the policy and restart the desk to bind those listeners.

For an organization deployment, use workforce mode with a confidential OpenID Connect client and a dedicated HTTPS desk origin. A local administrator binds each verified issuer and subject to a stable employee ID, role and recipient assignment. [Workforce setup and offboarding](../../site/content/guide/workforce.md)

For the local simulator desk, use the database administration CLI to grant access. The command prints a private credential valid for eight hours. Repeating a grant rotates the credential and replaces the assignments.

```sh
target/debug/gwad grant alex dispatcher 0e5453540000000001
target/debug/gwad grant sam viewer --all
target/debug/gwad revoke alex
```

A viewer can inspect assigned gateways and read history. A dispatcher can also submit, dispatch and supersede reads. Revocation takes effect on the next API request. Read details show the submitting employee, the latest 20 dispatch attempts and any certificate replacement. Direct CLI operations are attributed to `local-cli`.

**Dispatch read** records the employee’s decision in PostgreSQL and returns immediately. Close the tab or return to the queue. Reopen the read to see its receipt, attempts and result. Use the receipt-state filter to find stopped reads. If access changes, an assigned dispatcher can review the pending job again. A changed route requires a reviewed successor.

Each receipt allows three reservations within ten minutes. A transport failure delays the next reservation by at least five seconds after the first attempt and thirty seconds after the second. A crash can leave delivery uncertain. A repeated read can reach the meter, but each job stores one final result. One desk can run four exchanges at once, with one per recipient. The database admits up to 1,000 open receipts.

The desk's REST API lives under `/api/v1` and is described by an [OpenAPI 3.1 document](../../site/static/contracts/api/v1/openapi.json), also served at `/api/v1/openapi.json`. Submit a read with `client_reference` in the body and in `Idempotency-Key`. A repeat returns the same read, and a reused reference with other content gets `422`. Errors are RFC 9457 problem details. Dispatch by posting `{"after":0}` to `/api/v1/reads/{id}/dispatches` on the first review, then follow the `Location` returned with HTTP 202. If the response is lost, repeat the same body. Use a later receipt number only after a new review. At capacity, HTTP 429 carries a five-second `Retry-After`. If the read is locked, HTTP 503 carries a one-second `Retry-After`. Retry with the same reviewed number. [REST API guide](../../site/content/guide/api.md)

`gwad ui ADDR --ops-listen ADDR` adds `/livez`, `/readyz` and OpenMetrics `/metrics` on a listener of their own. They carry counts, never a gateway, household or employee.

`gwad` is built on [gwa-service](../../crates/gwa-service/), which answers every error as problem details, checks the Host, admits 24 requests at a time, times one out after 32 seconds and sets a strict Content-Security-Policy.

<picture><source media="(prefers-color-scheme: dark)" srcset="../../site/static/img/desk-gateway-dark.webp"><img src="../../site/static/img/desk-gateway-light.webp" alt="A gateway's page: its commissioned identity, the read queue link and its revision history" width="1280"></picture>

Filter the queue by status or recipient, or enter `#123` to open read 123 directly. Read details link to pending work using the same certificate. In the gateway directory, filter by name, recipient or status and open a gateway to see its revision history, commissioning receipt IDs and reasons. A pending read on an older revision needs a reviewed successor.

Run one callback-owning desk per fleet database. Routes can share a listener. If a configured address is occupied at startup, the desk can still show receipts. Restore the listener and restart the desk to resume dispatch. Stop the desk before using a one-shot CLI worker on the same address.

For a one-shot read, run the following commands against a commissioned gateway. Replace the job ID with the value printed by `submit`.

```sh
gwad submit morning-read 0e5453540000000001 --window-start 900
gwad run 1
gwad get 1
```

A read covers three quarter-hour slots. The receipt and job keep their original target revision. After a reviewed replacement, use `gwad supersede JOB_ID REVISION --reason TEXT`, then run the successor ID.

For a persistent installation, set `GWAD_DATABASE_URL` from your service environment and run `gwad init` once in a fresh database. The initialization role needs permission to create the `gwad` schema. Use a direct connection or a session-pooling endpoint. Each active dispatch holds one physical PostgreSQL session for its recipient. Other recipients can dispatch concurrently. Remote TCP connections verify the database server's certificate and hostname. Supply `sslrootcert` in the connection URL for a private CA.

To tell other platforms about reads, bind each gateway to its household and add an `events` section with subscribers to the provisioning policy. Every terminal read is then delivered as a signed CloudEvent that names the metering point. A data-protection request erases the household from the CLI, or arrives as a signed `erasure@1` event on the inbound listener.

```sh
gwad installation set 0e5453540000000001 --metering-point DE0001234567890123456789012345678 --unit hp-1
gwad events list
gwad erase metering-point DE0001234567890123456789012345678 --basis request
```

[Events and erasure guide](../../site/content/guide/events.md)

The service walkthrough includes fixture provisioning and device startup. The recovery lab accepts a dedicated test database through `GWAD_TEST_DATABASE_URL` or starts a disposable PostgreSQL container. [Service walkthrough](../../site/content/guide/services.md)
