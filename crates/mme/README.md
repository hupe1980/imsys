# mme

`mme` models the cumulative import register of a virtual German *moderne Messeinrichtung* (mME), the basic electricity meter behind a smart meter gateway, for simulators and tests. Supply observation times and exact energy increments in tenths of a watt-hour. The meter retains the latest N observations in a fixed-size ring, independently of gateway connectivity. It builds on bare metal with zero dependencies.

```rust
use mme::Meter;

let mut meter = Meter::<96>::new("bench-meter", 0, 12_340)?;
meter.advance(900, 15)?;
meter.advance(1800, 25)?;
assert_eq!(meter.current().import_dwh, 12_380);
assert_eq!(meter.usage(0, 1800), Some(40)); // 4.0 Wh consumed
# Ok::<(), mme::Error>(())
```

Usage requires both endpoints to be present. Each accepted observation advances time, including intervals with zero consumption. Meter restarts begin with the opening register supplied by the caller.

`DisplayPeriod::window` gives the two register timestamps for a completed consumption period. Age 1 is the newest. A week is seven powered days, a month is 30 and a year is 365. Windows refresh after each whole 24 hours since the supplied opening time.

```rust
use mme::DisplayPeriod;

let day = 86_400;
assert_eq!(DisplayPeriod::Week.window(0, 8 * day, 1), Some(day..=8 * day));
assert_eq!(DisplayPeriod::Year.window(0, 300 * day, 1), None);
```

The daemon archives daily endpoints and subtracts their exact register values. Its local display uses the May 2018 FNN Basiszähler profile, sections FBZ_0482 and FBZ_0431. [Profile, pp. 63–64](https://www.vde.com/resource/blob/2345790/e6c822aa22d51592aba388f6a5ceaed2/fnn-hinweis--lastenheft-basiszaehler---funktionale-merkmale---2018--data.pdf#page=63)

Run the loopback meter with `cargo run -p mme-sim -- --interactive`. MSRV 1.90. [Operator guide](https://hupe1980.github.io/imsys/guide/services/)

Licensed under MIT OR Apache-2.0.
