# smgw-core

`smgw-core` holds the allocation-free metering engines (tariff use cases, TAF) of a smart meter gateway under BSI TR-03109-1, for embedded gateway firmware and simulators. Commission a meter channel and supply its readings, timestamps and quality. The crate builds with `no_std`, without an allocator, and has zero dependencies.

| Engines | What they do |
| --- | --- |
| TAF 1, 2 and 6 | Select a billing close or daily opening balance and derive tariff registers. |
| TAF 7, 8 and 15 | Record series, calculate interval and maximum demand, and backfill a meter's registered history. |
| TAF 9, 10 and 14 | Deliver active power, grid-state measurements and measurement blocks on the configured triggers. |

From a workspace checkout, run `cargo run --locked -p smgw-core --example taf8` to see a 300 Wh increase over 15 minutes produce 1,200 W mean demand. Each engine has an example with the same name. Use `taf15::Profile::capture_batch` to commit overlapping reads together and preserve the original records if the batch fails.

The `wakeup` module constructs and parses gateway administrator datagrams. Use `WakeUpPrefix::new` to obtain the exact message bytes to sign, and `with_p256_signature` to attach the fixed-width signature components. `parse` returns an `UnverifiedWakeUp` that requires recipient, signature, freshness and replay verification by the host.

MSRV 1.90. [Metering guide](https://hupe1980.github.io/imsys/guide/metering/) · [Load profiles](https://hupe1980.github.io/imsys/guide/load-profiles/) · [Wake-up verification](https://hupe1980.github.io/imsys/guide/wakeup/)

Licensed under MIT OR Apache-2.0.
