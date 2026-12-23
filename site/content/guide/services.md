+++
title = "Run the administrator, gateway, meter and EMT"
description = "Run a simulated smart meter gateway estate: order a delivery to the EMT, read gateway state and logs, acknowledge an alarm and recover an order."
weight = 9
+++

`gwad` administers the gateway and serves the GWA desk. The tools `smgw-sim`, `mme-sim` and `emt-sim` simulate that gateway, its electricity meter and the external market participant (EMT) it delivers to. The administrator orders and the gateway delivers: meter values go from the gateway to the EMT, signed and encrypted, and never through `gwad` (TR-03109-1 v2.0 §2.2.3).

## Open the consoles

From the repository root, after `just doctor`:

```sh
just demo
```

It builds everything, starts a disposable PostgreSQL, two commissioned gateways with their meters and the desk, and an EMT for each gateway, and prints their private links. The fixture contains sixteen simulated quarter-hours, one accepted order, one pending order, and the state and system log of both gateways. The workshop gateway has lost its time, so the desk opens with an alarm.

| Workspace | Try it |
| --- | --- |
| mME | Open **Meter register**, enter Wh per interval and advance the clock. **Consumer display** shows completed periods. To restart the four histories, review the meter time and confirm **Clear display history**. |
| SMGW | **Gateway status** shows the commissioned connections. Pause or resume wake-ups, or lose and restore its clock synchronization. Open **Event journal** to follow the callback, the meter read and the delivery. |
| GWA | Open **Orders → Pending**, select the order and choose **Dispatch order**. Return to the orders after the receipt appears. Reopen the order to see the gateway's answer and its attempts. Use **New order** for a historic export or an on-demand delivery, and **Gateway directory** to find a gateway by recipient, name, firmware or what needs attention. |
| EMT | **Deliveries** shows each window the gateway delivered with its exact values in Wh. A repeat of the same values is counted, not kept twice. **Refused** lists deliveries whose peer, signature or encryption did not match commissioning. |

<figure class="shot"><a href="../../img/desk-order-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../../img/desk-order-dark.webp"><img src="../../img/desk-order-light.webp" alt="The GWA desk showing an accepted order with its delivery note and dispatch receipt" loading="lazy" width="1280"></picture></a><figcaption>Order details: what was ordered, the gateway's answer and the dispatch receipt. The desk follows your light or dark scheme and adapts to a phone.</figcaption></figure>

<figure class="shot"><a href="../../img/emt-light.webp" title="Open full size"><picture><img src="../../img/emt-light.webp" alt="The EMT console with the latest delivery: three quarter-hour values in Wh" loading="lazy" width="1280"></picture></a><figcaption>The EMT console: the values arrive here, signed by the gateway and encrypted for the EMT. A repeated delivery of the same values is kept once.</figcaption></figure>

The meter clock starts at 1970-01-01 00:00 UTC. Each service authorizes its own loopback browser session. Ctrl-C removes the fixtures, keys and database; `just demo-down` cleans up after a demo that was killed.

## Work through what waits

The rail lists the work queues with their live counts: orders to dispatch, dispatches that stopped, orders that failed in the last 24 hours, limits in force, and gateways with an alarm, a wrong clock, no contact or an expiring certificate. Each opens the list it counts, and the counts follow an employee's own gateways.

To dispatch several orders, open **To dispatch**, select them or the whole page, and choose **Dispatch**. The desk shows what goes out and asks once. Each order gets its own receipt, and one that could not go is named with its reason and stays selected. An order whose gateway changed since it was placed cannot be selected; it needs a successor.

To find one order, enter a metering point, a client reference, a recipient or `#` and its number, in the list or after <kbd>Ctrl</kbd> <kbd>K</kbd> (<kbd>⌘</kbd> <kbd>K</kbd> on a Mac).

## Operate a fleet

In **Gateway directory**, open **Demo gateway** and **Workshop gateway** to place orders for two independently commissioned meters. Both gateways call the same GWA listener and deliver to their own EMT. Order details identify the employee who placed the order and who dispatched each attempt. If the revision changes, select **Review replacement revision**, check the target and reason, then **Place successor order**.

If a callback is interrupted, the detail view shows the receipt and its next eligible time. **Dispatch stopped** in the rail lists the orders that need another decision. Review the reason before dispatching again. A changed revision requires a successor. Closing the browser leaves an accepted dispatch running.

For an organization deployment, follow the [workforce sign-in guide](../workforce/). For a local GWA console, run `gwad grant alex dispatcher RECIPIENT` or `gwad grant sam viewer --all` against the initialized database. Give the printed credential to its employee privately. Use it on the sign-in screen at the URL printed by `gwad ui ADDR --desk web/desk/dist`, after building the desk with `just desk`. Credentials expire after eight hours. Rerun the grant to rotate access or use `gwad revoke alex` to end it.

## Read a gateway's state and logs

Open a gateway in **Gateway directory** and choose **Refresh state**. The desk places the order and dispatches it in one step; the gateway answers on its callback with its firmware, clock, security module, firmware update and visible meters. **Fetch system log** and **Fetch calibration log** store the entries the desk does not hold yet, and a break in the entry numbers is shown as lost entries. A state read is all or nothing: if one object is refused or invalid, the page keeps the last complete state.

<figure class="shot"><a href="../../img/desk-gateway-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../../img/desk-gateway-dark.webp"><img src="../../img/desk-gateway-light.webp" alt="The workshop gateway's page: clock not synchronized, firmware, visible meters, one open alarm and the system log" loading="lazy" width="1280" height="1480"></picture></a></figure>

An alarm opens when a gateway reports an invalid clock, or when a log entry carries an event code you [watch](../operations/#watch-the-fleet). Each cause has at most one open alarm per gateway. A dispatcher closes it with a note; if the cause is still there at the next read, it opens again.

In the directory, **Needs attention** lists the gateways with an open alarm, with an invalid clock, silent for 24 hours, or with a certificate that expires within 90 days. **Firmware** finds every gateway on one version. The lab's certificates last seven days, so every demo gateway shows one that expires.

The administrator may read the system and calibration logs. The consumer log belongs to the consumer, and nothing in imsys requests it.

## Run the complete exchange

```sh
just services
```

It uses the `just db-up` database or `GWAD_TEST_DATABASE_URL` when set, and a disposable PostgreSQL otherwise.

The script builds the four binaries, provisions test credentials and verifies worker recovery, meter backfill, the EMT's exact values and wake-up replay rejection on loopback.

## Drive the processes yourself

Build once and provision a fresh fixture directory. The generator refuses to overwrite a previous fixture. Keep the replay database in a private directory and reuse it across gateway restarts.

```sh
cargo build --locked -p mme-sim
cargo build --locked -p smgw-sim -p emt-sim
cargo build --locked -p gwad -p xtask
just desk
target/debug/xtask gen-pki target/services-pki
mkdir -p -m 700 target/services-state
```

Run the meter in the first terminal. If port 4059 is occupied, choose a free port and use it in the gateway command too. Its DLMS Profile Generic serves cumulative import energy on OBIS `1-0:1.8.0*255`, with quarter-hour reference times, measured times and meter status. The synthetic public-client association uses loopback TCP and a four-second deadline. To read the same meter over SML, add `--protocol sml` here and `--meter-protocol sml` to the gateway command.

```sh
target/debug/mme-sim --listen 127.0.0.1:4059 --history gap
```

Run the EMT in a second terminal. It holds the only key that opens a delivery and prints each one it accepts.

```sh
target/debug/emt-sim serve target/services-pki/delivery/emt 127.0.0.1:41003
```

Run one commissioned gateway in a third terminal. Its arguments select the management and delivery bundles, the replay database, the UDP listen address, the GWA callback address, the meter address and the EMT address.

```sh
target/debug/smgw-sim serve target/services-pki/management/smgw target/services-pki/delivery/smgw \
  target/services-state/replay.redb 127.0.0.1:41001 127.0.0.1:41002 127.0.0.1:4059 127.0.0.1:41003
```

## Commission the gateway

In a fourth terminal, open a shell on a disposable PostgreSQL and initialize the catalog. Run the remaining commands in that shell. For a persistent installation, supply your own `GWAD_DATABASE_URL` instead.

```sh
python3 xtask/gwad-postgres.py -- "$SHELL"
target/debug/gwad init
```

The service-owned policy binds a recipient and bundle handle to an expected peer fingerprint. For this synthetic installation, take the SMGW leaf pin from the PKI generator’s manifest. Keep the policy and its credential directories writable only by the commissioning administrator. Bundle directories are relative to the policy file.

```sh
export GWAD_PROVISIONING="$PWD/target/services-pki/provisioning.json"
pin=$(awk '$1 == "management" && $2 == "smgw" { print $5 }' target/services-pki/manifest.tsv)
cat > "$GWAD_PROVISIONING" <<EOF
{"listeners":["127.0.0.1:41002"],"bundles":[
  {"recipient":"0e5453540000000001","handle":"demo","path":"management/gwa","pin":"$pin"}
]}
EOF
cat > target/services-state/gateways.json <<'EOF'
[{"op":"upsert","recipient":"0e5453540000000001","name":"Demo gateway",
  "tr_edition":"2.0","bundle":"demo","callback":"127.0.0.1:41002","wakeup":"127.0.0.1:41001"}]
EOF
target/debug/gwad inventory preview target/services-state/gateways.json > target/services-state/review.json
cat target/services-state/review.json
```

`tr_edition` is the TR-03109-1 edition the gateway is certified for, `1.1` or `2.0`. The WAN-API starts with 2.0, so a gateway on 1.1 stays in the inventory and takes no order. The BSI allows its installation until 2027-12-31, and `preview` refuses a new one after that day. Add `"tr_certificate": "BSI-K-TR-1234-2026"` to record the gateway's certificate ID. `preview` reads `certificate_expires` from the pinned certificate.

Check each recipient, before/after revision, edition, fingerprint, certificate end date and pending-order count. Apply the reviewed file with a unique request ID and reason. Repeat the same command to recover its receipt after a disconnect. A conflict requires a fresh preview. Each manifest can contain up to 500 recipients and 1 MiB of JSON.

```sh
target/debug/gwad inventory apply target/services-state/review.json lab-install --reason "Commission demo gateway"
target/debug/gwad inventory receipt lab-install
```

## Place, run and inspect an order

Submit binds the order to the current active revision, certificate and three-slot quarter-hour window. Add `--on-demand` for the current reading instead of a historic window, or `--state`, `--system-log` or `--calibration-log` to read the gateway itself. [Power limits](../limits/) take `--limit`. Run uses the committed route and checks its provisioned identity before sending. Use the ID printed by `submit` below.

```sh
target/debug/gwad submit morning-order 0e5453540000000001 --window-start 0
target/debug/gwad run 1
target/debug/gwad get 1
```

`run` prints the gateway's answer, never a value:

```text
ORDER id=1 kind=historic state=accepted revision=1
DELIVERY the gateway sends the readings to its EMT
```

The EMT terminal prints the delivery with its exact values, one `RECORD` per slot. Reuse the submission key to retrieve the same order. Use a new key for another recipient, kind or window. Keys accept 1–128 ASCII letters, digits, dots, underscores and hyphens.

| State from `get` | Operator action |
| --- | --- |
| `pending` | For a one-shot CLI order, run the ID and inspect it after an interruption. For an accepted desk dispatch, follow its receipt. One worker owns the recipient during dispatch. Other recipients can run concurrently with their commissioned callback listeners. |
| `accepted` | The gateway took the order and delivered to its EMT. Both `get` and a repeated `run` return this answer without contacting the gateway. |
| `completed` | The desk stored the state or log entries. Open the gateway's page to read them. |
| `superseded` | Follow the successor ID to run or inspect the order with its replacement certificate. |
| `failed` with `REFUSED reason=meter-unavailable` | The authenticated gateway reported a meter outage (`TST.1.0`). Once the meter is healthy, submit a new key for a fresh order. |
| `failed` with `REFUSED reason=refused` | The gateway refused the order itself; `refusal` names its WAN-API code. |

An interrupted worker may order the same window twice, and the EMT then receives it twice; it keeps it once. PostgreSQL commits the answer and its event together. Use direct connections or session pooling so the worker holds its recipient lock until disconnect. Remote connections verify the server certificate and hostname. If the clock falls behind the last wake-up timestamp, retry when UTC catches up.

To backfill the quarter-hour yourself, stop `mme-sim`, restart it on the same address with `--history filled`, and submit and run a new order. In the EMT terminal, the 900-second slot shows coefficient 12355 and scale −1, or **1235.5 Wh**. Stop the gateway, meter and EMT with Ctrl-C.

## Replace a pending order after certificate rollover

Provision the replacement bundle and peer pin, then preview and apply the changed manifest. Review its receipt and use the new revision number to supersede the old order. A change to the route also needs review when the certificate stays the same.

```sh
target/debug/gwad supersede 1 2 --reason "Scheduled certificate renewal"
target/debug/gwad get 1
```

The successor keeps the recipient and window. Repeating the same command returns that successor. If dispatch is active, wait for it to finish and review the current state. To retire a recipient, preview an entry such as `{"op":"retire","recipient":"0e5453540000000001"}` inside a manifest array. Retired gateways and their earlier revisions remain visible to assigned employees. Omitting a recipient leaves its revision in place.

## Understand the simulator boundary

The roles and connection direction follow the BSI management workflow. After a signed wake-up the gateway calls back, and the administrator sends a WAN-API 2.0.0 order over mutually authenticated TLS: `POST …/requestHistoricMeterReadings` for a historic export or `PUT …/objects/01005e31803b` for an on-demand delivery. A state or log order sends `GET` requests for the gateway's own objects instead. For a delivery, the gateway reads the meter over the separate LMN connection (DLMS/COSEM or SML), answers the order, and posts the values as an INFO-REPORT to its EMT: CMS SignedData by the gateway inside EnvelopedData for the EMT, over its own pinned TLS. The export inside is a lab representation of the TR-03109-1 Annex 2 content: gateway, meter, OBIS channel, unit and the captured rows. [BSI operating processes §3.1](https://www.bsi.bund.de/SharedDocs/Downloads/DE/BSI/Publikationen/TechnischeRichtlinien/TR03109/TR-03109-1_Anlage_Betriebsprozesse_v2_0.pdf?__blob=publicationFile&v=2) · [BSI Webservices annex §2.2](https://www.bsi.bund.de/SharedDocs/Downloads/DE/BSI/Publikationen/TechnischeRichtlinien/TR03109/TR-03109-1_Anlage_2_Webservices_v2_0.pdf?__blob=publicationFile&v=3)

Give each daemon its own management credential bundle. Only the GWA bundle contains the wake-up private key. Each TLS endpoint trusts its management root and pins the commissioned peer leaf. The gateway retains accepted wake-up timestamps on disk. Run another gateway with its own commissioned identities, listener and replay store when simulating a separate installation. [Wake-up policy](../wakeup/) · [Security providers](../security/)

## Measure during a gateway outage

Stop any meter using port 4059 and run `cargo run --locked -p mme-sim -- --interactive`. The opening register is 1234.0 Wh. With the gateway disconnected, enter:

```text
advance 15
advance 25
usage 0 1800
show
```

The meter reports 40 deci-Wh of consumption and a final register of 1238.0 Wh. Reconnect the gateway and submit a fresh order to recover the missing quarter-hours. The service lab commissions the first three slots. The meter itself retains the latest 96 observations and serves each new connection from a consistent snapshot. With this disposable invocation, restarting the meter opens a fresh register.

Run `cargo test --locked -p mme-sim --test outage` for the automated disconnect and reconnect scenario. [Meter API](../../api/mme/index.html)

## Read the consumer display

Stop the interactive meter and run `cargo run --locked -p mme-sim -- --state target/services-state/meter.sqlite` using the private directory created above. This command enables the console and keeps the meter across restarts. From a new database, these commands simulate two years with a uniform increment of 0.1 Wh per quarter-hour.

```text
advance 1 35040
display year
advance 1 35040
display year 2
```

Both annual queries report `dwh=35040`, or **3.504 kWh**. You can stop and restart with the same file between commands. Time advances only when you issue an advance. The console acknowledges a batch after committing its readings. An existing DLMS association keeps its snapshot until reconnect.

| Command | Period | Oldest available age after two years |
| --- | --- | --- |
| `display day` | 24 powered hours | 730 |
| `display week` | 7 powered days | 104 |
| `display month` | 30 powered days | 24 |
| `display year` | 365 powered days | 2 |

Age 1 selects the newest complete period. On day eight the latest week spans the end of day one through the end of day eight. A query before the first complete period returns `unavailable`. A completed period with no usage returns zero. The import display follows the publicly documented May 2018 FNN Basiszähler v1.4.1 profile. [FNN profile, pp. 63–64](https://www.vde.com/resource/blob/2345790/e6c822aa22d51592aba388f6a5ceaed2/fnn-hinweis--lastenheft-basiszaehler---funktionale-merkmale---2018--data.pdf#page=63) · [MsbG § 61(3)](https://www.gesetze-im-internet.de/messbg/__61.html)
