# smgw

`smgw` is the facade for building a smart meter gateway (SMGW) application in Rust: it composes the TAF metering engines, meter acquisition on the LMN, CLS sessions and wake-up verification behind Cargo features. The default build exposes the nine allocation-free metering profiles from `smgw-core` and the structural wake-up parser. Each adapter uses the same domain types as the standalone crates.

| Cargo feature | Gateway API |
| --- | --- |
| Default | `smgw::taf1` through the supported profiles and `smgw::wakeup::parse` for borrowed, unverified packet fields |
| `lmn` | `smgw::lmn::dlms::read_profile` imports a selected meter buffer into `smgw::taf15::Profile` |
| `lmn-blocking` | `smgw::lmn::dlms::BlockingReader` reads over a commissioned meter association with an explicit per-GET byte limit |
| `lmn-sml` | `smgw::lmn::sml::read_profile_pack` and `capture_reading` import SML electricity meter profiles and push readings |
| `lmn-oms` | `smgw::lmn::mbus::capture_telegram` records authenticated wireless M-Bus (OMS) gas telegrams |
| `cls` | `smgw::cls` exposes the allocation-free CLS session engine and relay models |
| `wakeup-verify` | Verify through a commissioned `smgw_sec::BrainpoolP256Verifier` and check recipient, freshness and replay watermark |
| `wakeup-store` | Persist the verified watermark across restarts with redb |

For the supplied Brainpool implementation, enable the `openssl` feature on `smgw-sec` and construct a `BrainpoolP256PublicKey` from a trusted public key. The `wakeup-verify` policy uses `no_std` and `alloc`.

Verify the bundled signature with `cargo run -p smgw --features wakeup-verify --example wakeup_verify -- --fixture`.

[Metering guide](https://hupe1980.github.io/imsys/guide/metering/) · [Load profiles](https://hupe1980.github.io/imsys/guide/load-profiles/) · [Wake-up verification](https://hupe1980.github.io/imsys/guide/wakeup/) · [CLS sessions](https://hupe1980.github.io/imsys/guide/cls/) · The WAN side lives in [smgw-wan](https://docs.rs/smgw-wan).

MSRV 1.90. Licensed under MIT OR Apache-2.0.
