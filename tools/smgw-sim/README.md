# smgw-sim

Simulate one commissioned smart meter gateway. The gateway accepts signed wake-ups over UDP, opens an authenticated callback to its configured administrator and acquires meter history from its configured local meter. Add `--meter-protocol sml` for an SML meter (`mme-sim --protocol sml`). The default is DLMS/COSEM.

Append `--ui 127.0.0.1:0` to the command below and open the printed link for the reception control, event journal and most recent meter response.

```sh
cargo run --locked -p smgw-sim -- serve target/services-pki/management/smgw target/services-state/replay.redb \
  127.0.0.1:41001 127.0.0.1:41002 127.0.0.1:4059
```

Use the same private replay database across restarts. Meter history is held in memory and refreshed on each authorized profile read. Over DLMS, the meter must confirm release before new readings become visible. Over SML, the gateway imports one complete answer frame. For fixture setup and a process-level restart check run `python3 scripts/check-services.py` from the workspace root. [Service walkthrough](../../site/content/guide/services.md)

Several commissioned simulators can call one GWA console address. Each connects with its own bundle and confirms the signed wake-up associated with its callback.
