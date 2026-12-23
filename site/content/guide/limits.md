+++
title = "Power limits with evidence (§ 14a EnWG, § 9 EEG)"
description = "Limit a heat pump, wallbox or PV plant through its smart meter gateway, and prove from the gateway's log that the device confirmed it."
weight = 16
+++

A limit order caps the power of the devices behind a gateway for a time, or lifts the cap. The order completes only when the gateway's system log shows that every device it was sent to confirmed it. The log entry is the evidence: BSI.12020 when the gateway passes the limit on, BSI.12021 when the device answers.

## Record the site

```sh
gwad installation set 0e5453540000000001 --metering-point DE0001234567890123456789012345678 \
  --control-path box
```

| `--control-path` | The limit reaches the device |
| --- | --- |
| `box` | through a control box. Add `--relay-contacts` when the box switches contacts and cannot take an exact power |
| `direct` | from a gateway certified to control devices itself. It switches no relay contacts |

Both paths take the same order and leave the same evidence. A site without a control path takes no limit (`409`).

`--zero-feed-in YYYY-MM-DD` records the day the plant operator declared that the plant feeds nothing in. Its production then takes no limit, and it needs no control device (§ 29(5) MsbG).

## Order a limit

```sh
gwad submit limit-1 0e5453540000000001 --limit consumption 4200 --duration 900
gwad run 1
gwad submit limit-2 0e5453540000000001 --limit consumption none      # lifts it early
```

Over the [REST API](../api/), the same limit is:

```json
{"client_reference": "limit-1", "recipient": "0e5453540000000001", "revision": 1, "kind": "limit",
 "limit": {"direction": "consumption", "max_power_watts": 4200, "duration_seconds": 900}}
```

- `consumption` limits what the site's devices draw (§ 14a EnWG), `production` what they feed in (§ 9 EEG).
- Power and duration come together. A duration is 60 to 86,400 seconds, in whole minutes. Without both, the order lifts the cap in that direction.
- When a [platform account](../api/#platform-accounts) places a limit, the desk sends it at once. An employee's limit waits for a dispatcher, like every other order.

## Read the outcome

| `state` | `failure` | What happened |
| --- | --- | --- |
| `completed` | | The device confirmed. `limit.answered_at` is the time and `limit.answered_sequence` the log entry |
| `failed` | `gateway_refused` | The gateway refused the order; `refusal` is its code |
| `failed` | `device_refused` | The device refused the limit |
| `failed` | `unanswered` | The gateway sent the limit and the device did not answer in time |
| `failed` | `undelivered` | The dispatch ended without evidence that the limit reached the device. Place a new order |

When the exchange breaks off or the device answers late, the desk wakes the gateway again and reads the log before it sends anything: a limit the gateway already passed on is not sent twice. After `gwad run`, run the order again to do the same. A later limit in the same direction waits for that answer, and a retry never sends a limit that a later one has replaced.

A confirmed cap ends after its duration, when a later limit in the same direction replaces it, or when an order lifts it. `limit.end_reason` says which. The desk computes an expiry from the duration, because the gateway logs none.

<figure class="shot"><a href="../../img/desk-limit-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../../img/desk-limit-dark.webp"><img src="../../img/desk-limit-light.webp" alt="A completed limit order in the desk: when the limit was sent, when the device confirmed it with the log entries, and when it ends" loading="lazy" width="1280"></picture></a></figure>

The desk sends each step as a [signed event](../events/): `de.imsys.gateway.limit.confirmed`, `.failed` and `.ended`.

## Test the control path

Add `--test`, or `"test": true` in the API. The limit works as any other, and the desk also sends `de.imsys.gateway.control-path.tested` with the date, the path and the result, passed or failed.

This is the metering point operator's own test. It does not replace the grid operator's test under § 9 EEG.

## What the simulator shows

`just demo` puts one gateway behind a control box and lets the other control its device directly. In the **SMGW** console, choose whether the device confirms, refuses or stays silent.

BSI WAN-API 2.0.0 defines no operation for a power limit. The order therefore uses a lab profile (`urn:smgw:simulator:limit:1`), and only the simulator understands it. A real gateway needs its manufacturer's operation in its place; the log entries follow the BSI's note *Steuerung mit Nachweisführung im SMGW* of 2025-09-16.
