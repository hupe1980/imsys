+++
title = "Gateway CloudEvents and GDPR erasure"
description = "Signed CloudEvents for deliveries, power limits, gateway state and alarms, by webhook or pull feed, and how erasure@1 erases a household."
weight = 12
+++

The desk tells other platforms how each gateway answered its order, whether a device confirmed its power limit, what a gateway reports about itself and which alarms it raised, and forgets a household when it is asked to. No event carries a meter value: the gateway delivers those to its EMT. Events are CloudEvents 1.0 in structured JSON. Subscribers get them as [Standard Webhooks](#deliver-events), other platforms [pull them](#pull-events). Every event is about a household's meter, so each one carries `dataclassification: confidential`, `dataregulation: GDPR` and `datacategory: standard`.

## The catalogue

- `de.imsys.gateway.delivery.accepted`: the gateway accepted an order and delivers its values to its EMT. [Schema v1](../../contracts/events/v1/de.imsys.gateway.delivery.accepted.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.delivery.accepted.json)
- `de.imsys.gateway.delivery.failed`: the gateway refused an order, with its `reason` (`meter-unavailable` or `refused`) and WAN-API `refusal` code. [Schema v1](../../contracts/events/v1/de.imsys.gateway.delivery.failed.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.delivery.failed.json)
- `de.imsys.gateway.delivery.superseded`: a pending order was replaced by a successor. [Schema v1](../../contracts/events/v1/de.imsys.gateway.delivery.superseded.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.delivery.superseded.json)
- `de.imsys.gateway.limit.confirmed`: the device confirmed a [power limit](../limits/), or that it is lifted, with the numbers and times of both log entries as `evidence`. [Schema v1](../../contracts/events/v1/de.imsys.gateway.limit.confirmed.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.limit.confirmed.json)
- `de.imsys.gateway.limit.failed`: a limit was refused, not answered or not delivered, with its `reason`. [Schema v1](../../contracts/events/v1/de.imsys.gateway.limit.failed.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.limit.failed.json)
- `de.imsys.gateway.limit.ended`: a confirmed cap expired, was replaced or was lifted. An expiry is computed from the duration. [Schema v1](../../contracts/events/v1/de.imsys.gateway.limit.ended.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.limit.ended.json)
- `de.imsys.gateway.control-path.tested`: a test order ended: the date, the control path and the result. [Schema v1](../../contracts/events/v1/de.imsys.gateway.control-path.tested.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.control-path.tested.json)
- `de.imsys.gateway.state.changed`: a state read completed, or the inventory changed the gateway. `data` is the gateway's whole state (revision, TR edition and certificate ID, certificate end date, last contact, firmware, clock, security module, visible meters), so a consumer replaces its copy and needs no earlier event. [Schema v1](../../contracts/events/v1/de.imsys.gateway.state.changed.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.state.changed.json)
- `de.imsys.gateway.alarm.raised`: a gateway's clock is invalid, or its log holds an event code the operator watches. [Schema v1](../../contracts/events/v1/de.imsys.gateway.alarm.raised.json) · [example](../../contracts/events/v1/examples/de.imsys.gateway.alarm.raised.json)
- `de.imsys.metering-point.erased`: the desk erased a household. Contract `erasure@1` (`urn:open-utility-stack:erasure:1`) · [example](../../contracts/events/v1/examples/de.imsys.metering-point.erased.json)
- `de.imsys.erasure.confirmed`: the desk answered another platform's erasure. Contract `erasure@1` confirmation (`urn:open-utility-stack:erasure:1:confirmation`) · [example](../../contracts/events/v1/examples/de.imsys.erasure.confirmed.json)

Every event names who caused it in `authtype` and `authid`: `user` with the employee who placed or ran the order, changed the inventory or erased the household (`local-cli` for the command line), `service_account` with the platform whose limit or erasure request the desk carried out, or `system` for a limit that ran out. Route on `dataschema`, never on `type`. The schemas are closed: a property the schema does not list is invalid, and an additive change keeps the URI. Deduplicate on `source` and `id`. An `id` is a UUIDv7, given once when the fact is recorded: a redelivery has the same one, and a restored database never reuses one. On a delivery or limit event, `subject` repeats the `client_reference` the submitter gave the order through the [REST API](../api/). `partitionkey` is the metering point, or `gateway:<recipient>` for state and alarms and while none is bound. Rust consumers can [open them typed](#consume-in-rust).

## Bind a gateway to its household

An order event names the metering point bound when the order was placed. Bind it before the first order, together with the controllable units behind the gateway that other platforms know (an EMS target, for example):

```sh
gwad installation set 0e5453540000000001 --metering-point DE0001234567890123456789012345678 --unit hp-1
gwad installation get 0e5453540000000001
```

A metering point or unit belongs to one gateway. The same command records the site's [control path](../limits/#record-the-site). Running `set` again replaces the whole record. Orders placed under the old binding keep the old metering point, and an erasure finds a household only by its current binding: when a household moves out, erase it before you bind the gateway to the next.

## Deliver events

Add an `events` section to the provisioning policy and restart `gwad ui`:

```json
"events": {
  "source": "https://gwa.example/tenants/lab/imsys",
  "inbound": "127.0.0.1:8471",
  "senders": [{ "name": "esales", "keys": ["keys/esales.whsec"] }],
  "subscribers": [{ "name": "meterstore", "url": "https://meterstore.example/events",
                    "key": "keys/meterstore.whsec" }]
}
```

`source` names your deployment and tenant. Key files hold one `whsec_` secret each and sit beside the policy. A sender can list two keys while you rotate. A subscriber URL must use HTTPS, or HTTP to a loopback address. Add `"ca_file"` to trust a private CA, which then becomes the only trust anchor for that subscriber.

Each event is written in the same transaction as the answer or erasure it reports. The desk posts it as `application/cloudevents+json` with `webhook-id` set to the event id. A 2xx answer acknowledges it. Until then, later events for that subscriber wait, and the desk retries with a backoff of one second up to one minute. Events every subscriber has acknowledged are deleted after seven days.

```sh
gwad events list            # each event with the subscribers it reached and those still pending
gwad events show 0193a1b2-0001-7e4f-8a9b-0c1d2e3f4a5b
```

## Pull events

A platform without a webhook endpoint reads the same events from `GET /api/v1/events`, in the order they were recorded:

```sh
curl -sS "https://desk.example.org/api/v1/events?limit=100&cursor=$LAST_ID" \
  -H "Authorization: Bearer $TOKEN"
```

Store `next_cursor` once you have processed the page and pass it back as `cursor`. You get the events of the gateways your [account](../api/#platform-accounts) covers. Erasure events name no gateway, so they need an account for the whole fleet (`--all`); without it, take `erasure@1` by webhook.

`410 Gone` means the desk no longer holds the event your cursor names, because it expired after seven days or its household was erased. Read the gateways again and start without a cursor. The feed needs `events.source` in the policy, but no subscriber.

## Erase a household

From the desk, by metering point, by unit or by gateway (`device`, the 18-digit recipient):

```sh
gwad erase metering-point DE0001234567890123456789012345678 --basis request --client-reference dsar-2026-11-0173
```

In one transaction, the desk deletes the order events that name that metering point and the limits ordered for it, removes the metering point from each order and deletes the binding. It also clears what the gateway said about the household: its visible meters, the arguments of its log entries, the notes on its alarms, and its state and alarm events. A state or log order in flight stores nothing. It then sends `erasure@1` to its subscribers, naming the metering point and listing in `also_known_as` its units and the gateway it was bound to (`device`, the recipient in lower-case hex, as order events carry it). A gateway outlives its households: a consumer erases what it filed under these references up to `erased_at`, not what a later household brought. An order still in flight records its answer without the metering point. The dispatch history stays, because it names only the gateway and the employee; without the binding, nothing in the desk links it to the household any more. The order page says "Metering point erased". The values themselves never reached the desk; the EMT erases what it holds on its own `erasure@1` path.

Another platform erases through the `inbound` listener: `POST /events` with a signed `erasure@1` event. The desk finds the household by `subject` and `also_known_as` (kinds `metering-point`, `unit` and `device`, the gateway recipient in hex), erases it as above and sends `erasure.confirmed` with `causationid` set to the request's id. The confirmation's outcome is `anonymised`: the binding and the metering point on each order are gone, and the dispatch history the desk keeps links to the household only through the metering point operator's own mapping, as `erasure@1` defines it. The listener answers `202` with `{"outcome":"anonymised"}`, `"none-held"`, `"duplicate"` when the same sender repeats a `source` and `id`, or `"ignored"` for another `dataschema`. A `source` and `id` another sender already delivered gets `409`: one sender can never pre-empt or replay another's request. An unsigned, wrongly signed or stale request gets `401`, one without a known `dataclassification` `400`, and a body over 64 KiB `413`. Confirmations go only to configured subscribers. The desk never posts to `confirm_to`.

Bind the inbound listener to loopback and put your gateway or mesh in front of it. The signature identifies the sender. The listener changes nothing for a request it cannot verify.

## Consume in Rust

[`gwa-events`](https://crates.io/crates/gwa-events) names every type, and with its `envelope` feature it opens a received body as exactly the type you expect. Anything else is refused: another type or `dataschema`, a lowered or unknown classification, or a missing GDPR marker, partition key or time.

```rust
use gwa_events::{DELIVERY_ACCEPTED, envelope, payload::DeliveryAccepted};

let event = envelope::open_as(DELIVERY_ACCEPTED, &body)?;
let accepted: DeliveryAccepted = event.data_as()?;
```

`cargo run -p gwa-events --features envelope --example envelope` builds an event as the desk does and opens it as a receiver. Verify the Standard Webhooks signature before you open the body.

## Check your consumer

`uv run xtask/check-events.py captured.json` validates a JSON array of the events you received against their schemas, and the `erasure@1` ones against the umbrella profile.
