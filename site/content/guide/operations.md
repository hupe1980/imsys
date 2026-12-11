+++
title = "Deploy, back up and restore the desk"
description = "Run the attested gwad image beside your TLS proxy, verify its provenance, watch the gateway fleet, and back up and restore the database."
weight = 14
+++

Each release publishes `gwad` with the built desk as `ghcr.io/hupe1980/imsys-gwad`. The image is distroless and runs as a non-root user. It carries build provenance and two SBOMs, all attested by the release workflow. The CycloneDX 1.6 SBOM describes `gwad`'s Rust dependencies from the lockfile, the format BSI TR-03183-2 v2.1 asks for. The SPDX 2.3 SBOM from BuildKit describes the image's layers. Both are attached to the GitHub release.

## Verify the image

```sh
gh attestation verify oci://ghcr.io/hupe1980/imsys-gwad:0.10.0 --repo hupe1980/imsys
gh attestation verify oci://ghcr.io/hupe1980/imsys-gwad:0.10.0 --repo hupe1980/imsys \
  --predicate-type https://cyclonedx.org/bom
gh attestation verify oci://ghcr.io/hupe1980/imsys-gwad:0.10.0 --repo hupe1980/imsys \
  --predicate-type https://spdx.dev/Document/v2.3
```

The first command checks that the image was built from this repository's release tag. The other two check its SBOMs. Deploy by digest: the release notes name it.

## Run it

The desk listens on loopback only, so your TLS proxy must share its network namespace. In Kubernetes that means a sidecar in the same pod. With Docker, it means `--network container:`:

```sh
docker run -d --name gwad \
  -e GWAD_DATABASE_URL -e GWAD_PROVISIONING=/etc/gwad/provisioning.json \
  -v /srv/gwad:/etc/gwad:ro -p 443:8443 -p 127.0.0.1:9464:9464 \
  ghcr.io/hupe1980/imsys-gwad:0.10.0
docker run -d --network container:gwad -v /srv/proxy:/etc/proxy:ro your-tls-proxy
```

The default command serves the desk on `127.0.0.1:8080` and the [probes and metrics](../api/#probes-and-metrics) on port 9464. To serve the [MCP tools](../api/#agents-over-mcp), add `--mcp`:

```sh
docker run ... ghcr.io/hupe1980/imsys-gwad:0.10.0 \
  ui 127.0.0.1:8080 --desk /usr/share/gwad/desk --ops-listen 0.0.0.0:9464 --mcp
```

Configure the proxy as the [workforce guide](../workforce/) describes, and publish `/mcp` if you serve it. `gwad` needs PostgreSQL 18. Run `gwad init` once against a fresh database: `docker run --rm -e GWAD_DATABASE_URL ghcr.io/hupe1980/imsys-gwad:0.10.0 init`.

## Watch the fleet

Set `GWAD_ALARM_EVENTS` to the gateway log events that need a person, as comma-separated `VENDOR.EVENT` codes from your gateways' documentation:

```sh
GWAD_ALARM_EVENTS=FNN.16004,TST.4
```

A fetched log entry with one of these codes, in any sub-event, opens an alarm and sends `de.imsys.gateway.alarm.raised`. An invalid clock always does. A malformed list stops the desk at start.

The desk contacts a gateway only when a dispatcher orders it, so a gateway nobody has ordered for a day counts as silent. Alert on `imsys_alarms_open`, `imsys_gateways_clock_unsynchronized`, `imsys_gateways_silent` and `imsys_gateways_certificate_expiring` from the [metrics](../api/#probes-and-metrics).

A gateway whose TLS certificate has expired cannot connect. Gateway certificates last two years ([TR-03109-4](https://www.bsi.bund.de/EN/Themen/Unternehmen-und-Organisationen/Standards-und-Zertifizierung/Smart-metering/Smart-Meterin-PKI/TechnRichtlinie/tr_03109-4.html)), so the desk flags one 90 days before its end. [Commission the renewed certificate](../services/#replace-a-pending-order-after-certificate-rollover) before then.

## Back up

```sh
pg_dump --format=custom --dbname="$GWAD_DATABASE_URL" --file=gwad-$(date -u +%Y%m%dT%H%MZ).dump
```

A custom-format dump is consistent while the desk runs. It holds the inventory, orders and dispatch receipts, gateway state, logs and alarms, households, grants, accounts and the event outbox; never a meter value. It does not hold the provisioning policy, its key files, the workforce configuration or the Standard Webhooks secrets. Back those up separately, encrypted.

A backup keeps households that were erased after it was taken. Let backups expire within the period your erasure policy allows, and keep the register of erasure requests outside the desk.

## Restore

```sh
createdb gwad_restored
pg_restore --no-owner --exit-on-error --dbname=gwad_restored gwad-20261207T0300Z.dump
```

Then, before the desk serves the restored database:

1. **Replay the erasures** made since the backup, because the restore brought those households back. Ask each configured sender to redeliver its `erasure@1` requests from that time: the restored desk does not know them, so it erases again. Replay your own from your register with `gwad erase metering-point ID --basis BASIS`.
2. **Point `GWAD_DATABASE_URL` at the restored database** and start `gwad ui`. Do not run `gwad init` on it, because the dump already holds the schema.

Every event has a UUIDv7 as its `id`, so the restored desk never reuses one and consumers never mistake a new fact for an old one. Events the subscribers acknowledged after the backup are delivered again with their original ids, and consumers drop them as duplicates. Orders placed after the backup are lost; place them again. Their order numbers are given out again, so match an order by its `client_reference`, not by its number. The EMT keeps a repeated delivery once.

`python3 xtask/check-restore.py` runs this runbook against a disposable PostgreSQL in `just test` and CI.
