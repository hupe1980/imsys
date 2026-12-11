# smgw-sim

Simulate one commissioned smart meter gateway with one TAF 7 processing profile (logical device `taf7-1`, EMT profile `emt-1`). The gateway accepts signed wake-ups over UDP and calls its administrator back over pinned mutual TLS. On a WAN-API 2.0.0 order it reads its meter, answers the order, then signs and encrypts the values and posts them as an INFO-REPORT to its EMT. The administrator receives the answer and never a value. State and log reads are answered with the gateway's own objects; its system log keeps the latest 256 events under the lab vendor `TST`.

| The gateway | When |
| --- | --- |
| Answers `TST.1.0` | Its meter could not be read |
| Answers `FNN.16004.1` | The order is malformed or names another profile |
| Accepts, then delivers to the EMT | Otherwise |

Add `--meter-protocol sml` for an SML meter (`mme-sim --protocol sml`). The default is DLMS/COSEM. Append `--ui 127.0.0.1:0` and open the printed link for the reception control, the clock (losing its synchronization raises an alarm on the desk), the event journal, the most recent meter response and the EMT it delivers to.

```sh
cargo run --locked -p smgw-sim -- serve target/services-pki/management/smgw target/services-pki/delivery/smgw \
  target/services-state/replay.redb 127.0.0.1:41001 127.0.0.1:41002 127.0.0.1:4059 127.0.0.1:41003
```

The arguments are the management and delivery bundles, the replay database, the UDP wake-up address, the GWA callback address, the meter address and the EMT address. Run [emt-sim](../emt-sim/) on the EMT address first. Use the same private replay database across restarts. Over DLMS, the meter must confirm release before new readings become visible. Over SML, the gateway imports one complete answer frame. `just services` provisions fixtures and checks process restarts. [Service walkthrough](../../site/content/guide/services.md)

Several commissioned simulators can call one GWA console address. Each connects with its own bundle and confirms the signed wake-up associated with its callback.
