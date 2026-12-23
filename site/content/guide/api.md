+++
title = "Smart meter gateway REST API"
description = "Order deliveries and gateway reads with your own reference, retry safely, find unhealthy gateways, follow events and connect platforms or agents."
weight = 13
+++

The GWA desk's REST API is the one its browser page uses. Another platform places an order with its own reference, a dispatcher dispatches it, and the gateway's answer arrives as a [signed event](../events/) that carries the same reference. The gateway delivers the meter values to its EMT, so no response or event of this API carries one (TR-03109-1 v2.0 §2.2.3). Errors are [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem details.

[OpenAPI 3.1 document](../../contracts/api/v1/openapi.json) · served by the desk at `/api/v1/openapi.json`

The browser desk is generated against the same document, so it cannot drift from it. Run `gwad ui ADDR` without `--desk` to serve only the API.

## Operations

| Operation | Method and path | Agent tool |
| --- | --- | --- |
| List orders | `GET /api/v1/orders` | `list_orders` (read) |
| Count what waits for a person | `GET /api/v1/queues` | `get_queues` (read) |
| Place an order | `POST /api/v1/orders` | none |
| Show an order | `GET /api/v1/orders/{id}` | `get_order` (read) |
| Dispatch an order | `POST /api/v1/orders/{id}/dispatches` | none |
| Show a dispatch receipt | `GET /api/v1/orders/{id}/dispatches/{number}` | `get_dispatch` (read) |
| Supersede an order | `POST /api/v1/orders/{id}/supersede` | none |
| List gateways | `GET /api/v1/gateways` | `list_gateways` (read) |
| Show a gateway | `GET /api/v1/gateways/{recipient}` | `get_gateway` (read) |
| Show what a gateway last reported | `GET /api/v1/gateways/{recipient}/state` | `get_gateway_state` (read) |
| List a gateway's log entries | `GET /api/v1/gateways/{recipient}/log` | `list_gateway_log` (read) |
| Acknowledge an alarm | `POST /api/v1/alarms/{id}/acknowledge` | none |
| [Follow events](../events/#pull-events) | `GET /api/v1/events` | none |
| Show the signed-in employee | `GET /api/v1/session` | none |

Each read operation declares its tool name and the level `read` in `x-mcp`. An agent platform that derives tools from the document exposes those eight operations and nothing else.

## Agents over MCP

`gwad ui ADDR --mcp` serves those eight tools at `/mcp` over the [Model Context Protocol](https://modelcontextprotocol.io/) Streamable HTTP transport. It answers JSON, keeps no session, and lists no other tool. Each tool takes the operation's parameters and returns its JSON response, typed by the same schema. A call runs through the REST API with the caller's credential, so an agent sees exactly the gateways its grant names.

Give an agent an identity of its own with the viewer role: a [platform account](#platform-accounts) with role `viewer`, or on a local desk a viewer credential. A dispatcher's credential, a submitter account, or a workforce session that can dispatch gets `403`, because an agent that holds one could act on it outside MCP. Each call counts in the request metrics as the REST request it makes.

An MCP client that speaks the MCP authorization profile needs only the URL: the `401` from `/mcp` names the desk's [RFC 9728](https://www.rfc-editor.org/rfc/rfc9728) metadata, which names your identity provider. The client asks it for a token for `https://desk.example.org/mcp` and calls again.

```sh
gwad account create ops-agent "Ops agent" viewer --issuer https://login.example.org/realms/stack \
  --client ops-agent --all
claude mcp add --transport http imsys https://desk.example.org/mcp
```

On a local desk without an identity provider, pass a viewer credential instead:

```sh
gwad grant ops-agent viewer --all      # prints the agent's bearer credential
claude mcp add --transport http imsys http://127.0.0.1:8080/mcp \
  --header "Authorization: Bearer $AGENT_KEY"
```

The desk runs no model, and nothing on a metering or control path reaches MCP.

## Place an order

An order asks the gateway to deliver to its EMT, to report on itself or to limit a device:

| `kind` | The gateway | `window_start` |
| --- | --- | --- |
| `historic` | exports three consecutive quarter-hours from its profile history | the first quarter-hour, a multiple of 900 |
| `on_demand` | reads its meter now and delivers the current reading | the current quarter-hour; it names the UTC day |
| `state` | reports firmware, clock, security module, firmware update and visible meters | omit it |
| `system_log`, `calibration_log` | reports the log entries the desk does not hold yet | omit it |
| `limit` | caps the power of the site's devices, or lifts the cap; needs [`limit`](../limits/#order-a-limit) | omit it |

Send your reference as `client_reference` in the body and again in `Idempotency-Key`. The header is a quoted string, as in the IETF draft; the bare value works too.

```sh
curl -sS http://127.0.0.1:8080/api/v1/orders \
  -H "Authorization: Bearer $GWAD_CREDENTIAL" \
  -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: "order-2026-11-30-0173"' \
  -d '{"client_reference":"order-2026-11-30-0173","recipient":"0e5453540000000001","revision":1,"kind":"historic","window_start":0}'
```

The answer is `201 Created` with the order and its `Location`. A reference is 1 to 128 printable ASCII characters without a space at either end, and the desk compares it byte for byte. It belongs to the employee who sent it, so two employees can use the same reference.

| You send | The desk answers |
| --- | --- |
| The same request again | `201` with the same order: a lost response is safe to repeat |
| The same reference for another gateway, revision, kind, window or limit | `422`: choose a new reference |
| No reference, or no `Idempotency-Key` | `400` |
| An `Idempotency-Key` that differs from `client_reference` | `400` |
| A repeat while the first request still holds the reference | `409` with `Retry-After`: repeat it unchanged |
| An order for a gateway on TR-03109-1 v1.1 | `409`: it has no WAN-API and takes no order |
| A limit for a site without a control path | `409` |

The desk remembers a reference for as long as the order exists, and it never deletes orders. A reference is therefore never executed twice, however late it comes back.

The response is only an acknowledgement. Dispatch the order with `POST /api/v1/orders/{id}/dispatches` and `{"after": 0}`, then follow the `Location` of the `202` receipt, or wait for `de.imsys.gateway.delivery.accepted` or `…failed` with your `client_reference` in `data` and `subject`.

## The gateway's answer

| `state` | Means |
| --- | --- |
| `pending` | Not yet answered: dispatch it, or it waits for its gateway |
| `accepted` | The gateway took the order and delivers the signed, encrypted values to its EMT |
| `completed` | The gateway answered a state or log order, and the desk stored all of it; or the device confirmed the limit |
| `failed` | The gateway refused. `failure` is `meter_unavailable` or `refused`; `refusal` is its WAN-API code, such as `TST.1.0`. A limit has [failures of its own](../limits/#read-the-outcome) |
| `superseded` | A reviewed successor on a newer gateway revision replaced it |

Only the gateway's framed answer counts. A connection that ends before it leaves the order `pending`, so a dispatcher can try again without sending it twice. Whether the values reached the EMT is the EMT's to confirm; it keeps a repeated delivery of the same values once.

## Find orders

`GET /api/v1/orders` lists 50 orders a page, newest first. Its filters combine:

| Parameter | Lists the orders |
| --- | --- |
| `search=<text>` | with exactly this metering point or `client_reference` |
| `recipient`, `kind`, `state` | of one gateway, kind or [state](#the-gateway-s-answer) |
| `dispatch_state=none` | nobody has dispatched; any other value names the latest receipt's state |
| `settled_after=2026-12-10T08:00:00Z` | that got their outcome at or after then |
| `in_force=true` | whose confirmed limit still holds |

`GET /api/v1/queues` counts what waits for a person in the caller's gateways: orders to dispatch, stopped and failed, limits in force, and gateways with an alarm, a wrong clock, no contact or an expiring certificate. Each count is the length of the list its filters give, up to 1,000.

## Find gateways that need attention

`GET /api/v1/gateways` takes health filters, which combine:

| Parameter | Lists the gateways |
| --- | --- |
| `search=<text>` | whose name starts with it, or with exactly this recipient, metering point or unit |
| `alarm=open` | with an alarm nobody has acknowledged |
| `clock=unsynchronized` | whose last state read reported an invalid clock |
| `contact_before=2026-12-10T08:00:00Z` | that last answered an order before then, or never |
| `certificate_before=2027-03-11T08:00:00Z` | whose TLS certificate expires before then |
| `firmware=<version>` | that last reported exactly this version |

Each entry carries its TR-03109-1 edition, certificate end date, last contact, clock, firmware and number of open alarms. `GET …/{recipient}/state` returns everything the gateway last reported, when it was read and its alarms; it never contacts the gateway. `GET …/{recipient}/log` lists stored entries newest first, filtered by `log` (`system` or `calibration`) and `search`.

## Problem details

Every error is `application/problem+json`: the desk's own refusals, the desk shell's (signed out, busy, timed out), and the framework's (an unparsable id or query, malformed JSON, a body over 4 KiB, an unknown path or method):

```json
{"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
 "detail": "this client reference already names an order of another gateway, revision, kind, window or limit"}
```

`detail` is written for the person at the desk. Decide by `status`, and honour `Retry-After` on `409`, `429` and `503`.

## Credentials

On a local desk, `gwad grant` prints a bearer credential that is valid for eight hours. A workforce desk accepts its OpenID Connect session, and writes also need the `X-CSRF-Token` from `GET /api/v1/session`. See [workforce sign-in](../workforce/). Platforms use [accounts](#platform-accounts).

On a local desk, and on any desk with platform accounts, a `401` carries `WWW-Authenticate: Bearer`, with `error="invalid_token"` when the request presented a token the desk refused.

## Platform accounts

Another platform, such as an MSB's market platform placing orders or an agent platform reading, reaches the desk with an access token from your identity provider. The desk issues and stores no secret for it. An administrator binds the platform's OAuth client to an account with a role and a scope; the binding grants access, so revoking it ends access at once.

| Role | May |
| --- | --- |
| `viewer` | Call the read operations and the MCP tools, and follow events |
| `submitter` | Also place orders (`POST /api/v1/orders`); a `limit` order is dispatched at once |

A person decides every other dispatch, because it wakes a gateway in someone's home. A power limit cannot wait for one, so the desk sends an account's own limit and names the account on the receipt. After `429` or `503`, repeat the limit with the same reference: the desk then sends the stored order. No account supersedes or acknowledges.

1. Name the issuers in a file and point `GWAD_ACCOUNTS_CONFIG` at it. The desk reads each issuer's RFC 8414 or OpenID Connect metadata and its keys at start. `ca_file` is optional, and is the only trust anchor for that issuer when set.

   ```json
   {"issuers": [{"issuer": "https://login.example.org/realms/stack"}]}
   ```

2. Bind the client:

   ```sh
   gwad account create mako "mako MSB" submitter \
     --issuer https://login.example.org/realms/stack --client mako-msb 0e5453540000000001
   gwad account list
   gwad account revoke mako
   ```

3. The platform asks its identity provider for a client-credentials token with the desk as resource (RFC 8707) and sends it as `Authorization: Bearer`.

The desk accepts a token only in the [RFC 9068](https://www.rfc-editor.org/rfc/rfc9068) profile: `typ` `at+jwt`, signed with RS256, PS256 or ES256 by a key the issuer publishes, `iss` a configured issuer, `aud` the desk's origin or its `/mcp`, `exp` in the future, and a `client_id` (or `azp`) bound to an active account. Anything else gets `401`. It keeps only the token's SHA-256, until the token expires. `GET /.well-known/oauth-protected-resource` (and `…/mcp`) answer the [RFC 9728](https://www.rfc-editor.org/rfc/rfc9728) metadata: the desk as resource and the configured issuers.

A revoked account keeps its name on its orders, and its client cannot be bound again. `just demo` starts a lab issuer and binds `mako`; it prints the `curl` that fetches a token.

## Probes and metrics

Start the desk with an operations listener for Kubernetes and Prometheus:

```sh
gwad ui 127.0.0.1:8080 --ops-listen 0.0.0.0:9464
```

| Path | Answers |
| --- | --- |
| `/livez` | `200` while the process runs |
| `/readyz` | `200` while PostgreSQL answers within two seconds, `503` otherwise |
| `/metrics` | OpenMetrics text |

| Metric | Meaning |
| --- | --- |
| `imsys_build_info{version}` | The running version |
| `imsys_http_server_requests_total{route,status}` | API requests by route template |
| `imsys_http_server_request_duration_seconds{route}` | API latency |
| `imsys_dispatch_enabled` | 1 when the desk owns its callback listeners |
| `imsys_database_up` | 1 when the last scrape reached PostgreSQL |
| `imsys_dispatch_receipts_open` | Receipts queued, running or waiting to retry (the desk admits 1,000) |
| `imsys_gateways{state}` | Gateways in the inventory, `active` or `retired` |
| `imsys_gateways_clock_unsynchronized` | Active gateways whose last state read reported an invalid clock |
| `imsys_gateways_silent` | Active gateways that have not answered an order for 24 hours, or never |
| `imsys_gateways_certificate_expiring` | Active gateways whose TLS certificate expires within 90 days, or has expired |
| `imsys_alarms_open` | Alarms nobody has acknowledged |
| `imsys_events_undelivered{subscriber}` | Events a configured subscriber has not acknowledged |
| `imsys_authentications_total{kind,outcome}` | Authentications by `credential`, `session` or `account`, and `accepted`, `refused` or `unavailable` |

Labels carry route templates and configured subscriber names only, never a gateway, metering point, employee, account or value. The listener answers nothing else, so it may bind a non-loopback address while the desk stays on loopback.

Every platform of the stack prefixes its metrics with its own name; the scrape job names the service:

```yaml
scrape_configs:
  - job_name: gwad
    static_configs:
      - targets: ["gwad:9464"]
```
