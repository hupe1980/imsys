+++
title = "Gateway device information and state"
description = "Verify a gateway's WAN-API device information offline, prepare an independent trial, and decode its clock, security module, firmware and logs."
weight = 11
+++

## Check the published example

From the workspace root, download the WAN OpenAPI document once and build the verifier. The commands below keep the public fixture and receipt in `target/`.

```sh
mkdir -p target/device-info
curl --fail --silent --show-error https://wan-api.smgw.biz/openapi.json \
  -o target/device-info/openapi.json
cargo build --locked -p xtask
target/debug/xtask device-info offline target/device-info/openapi.json \
  > target/device-info/receipt.json
cat target/device-info/receipt.json
```

The verifier runs offline. It checks the document and example digests, selects the device-information GET, and validates the logical device, object, class and XML namespace. Expect origin `published-example`, manufacturer `MFC` and firmware `1.2.3-56252`. A source update requires a fresh review of the pins. [WAN API](https://wan-api.smgw.biz/openapi.json) · [BSI Webservice APIs, Annex 2](https://www.bsi.bund.de/SharedDocs/Downloads/DE/BSI/Publikationen/TechnischeRichtlinien/TR03109/TR-03109-1_Anlage_2_Webservices_v2_0.pdf?__blob=publicationFile&v=3)

## Review a receipt

Record the SHA-256 of the approved receipt in your review log. Use that independently retained digest when checking a copy. The same verifier binary, case and input must reproduce the receipt. The output includes the verifier binary’s digest so a rebuilt binary can require a new review.

```sh
openssl dgst -sha256 target/device-info/receipt.json
target/debug/xtask device-info review target/device-info/openapi.json \
  target/device-info/receipt.json "$REVIEWED_SHA256"
```

## Prepare an independent trial

Run `target/debug/xtask device-info lab` to see the first missing prerequisite. For a private case, pass a version 1 JSON manifest. Start with `{"version":1}`. For each available entry below, add an object with a `file` name and the reviewed file’s lowercase `sha256`. Place regular files beside the manifest. Keep the manifest within 16 KiB, the inventory and protected response within 1 MiB each, and each supporting document within 16 MiB.

| Entry | Reviewed material |
| --- | --- |
| `peer_inventory` | Authorized independent peer, firmware and private expected device identity |
| `ics` | Peer’s implementation conformance statement and selected algorithms |
| `object_schema` | Applicable schema for device information and active firmware |
| `pki_policy` | Test trust and permitted TLS, signing and encryption roles |
| `revocation_data` | Revocation material for the selected policy |
| `protected_vector` | Independently produced protected response for this profile |

```sh
target/debug/xtask device-info lab /private/lab/case.json
```

Exit codes are 0 for a passed check, 1 for a failed check and 2 for blocked prerequisites. Preflight checks local file integrity. With every file present, live qualification remains blocked on provider verification and two witnessed gateway associations. Keep private case files in the lab. The preflight emits only public reason codes.

## Decode the gateway's state

`smgw_wan::state` reads the gateway's own objects over WAN-API 2.0.0. `Object::path(device)` gives the `GET` path on the logical device (`<smgw_id>.sm`), and a `decode_*` function opens the answer.

| `Object` | Logical name | Tells the administrator |
| --- | --- | --- |
| `TimeSync` | `01005e31803a` | Clock valid, last synchronization, deviation and round trip |
| `SecurityModule` | `01005e3180a2` | Key references of the root certificates and administrator keys; no key material |
| `FirmwareUpdate` | `01005e3180a1` | Update process state and the last update's URI |
| `Meters` | `01005e3180ab` | The wM-Bus meters the gateway sees: address, status, signal strength; install mode |
| `SystemLog` | `0000636201ff` | System events (vendor, event, sub-event, arguments), oldest first |
| `CalibrationLog` | `0000636202ff` | Calibration events, in the same form |

Page a log with `LogQuery { from_index, count }`: up to 2,000 entries per answer; pass the next record number to fetch only what is new. A gap in record numbers means the gateway's ring overflowed.

Each decoder refuses a body over the object's bound (16 KiB to 4 MiB), a DTD, an unknown namespace or element, and any logical device other than the commissioned one. No object carries a meter value. The consumer log (`0000636203ff`) has no path: it belongs to the consumer, never the administrator (PP-0073 FDP_ACF.1.4).

`gwad` reads these objects with a `state`, `system_log` or `calibration_log` order and shows them on the [gateway's page](../services/#read-a-gateway-s-state-and-logs). In your own administrator, call [`management::read_state` and `read_log`](../service-kit/#read-state-and-logs). To answer them from a gateway or a simulator, `smgw_wan::encode` writes the same documents. [State API](../../api/smgw_wan/state/index.html)
