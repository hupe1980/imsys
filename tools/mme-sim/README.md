# mme-sim

`mme-sim` serves a read-only electricity meter on loopback TCP, over DLMS/COSEM (default) or SML with `--protocol sml`. Each connection sees a snapshot of the cumulative import register and recent quarter-hour readings. The default address is `127.0.0.1:4059`.

| Mode | Meter state |
| --- | --- |
| `--history filled` (default) | Three readings at Unix seconds 0, 900 and 1800 |
| `--history gap` | Same fixture with the middle reading omitted |
| `--interactive` | In-memory register starting at 1234.0 Wh |
| `--state FILE` | SQLite-backed register and local consumer display, retained across restarts |

Pass `--ui 127.0.0.1:0` to open the browser register and historical consumption display. Open the private URL printed at startup. A `--history` fixture is read-only. With `--state FILE`, register advances persist across restarts.

```sh
cargo run --locked -p mme-sim -- --state meter.sqlite
```

Type `advance 15` to add 1.5 Wh and advance the clock by 15 minutes. `advance 1 96` adds 0.1 Wh in each of 96 intervals as one transaction. Use `show` for the recent profile, `usage FIRST LAST` for the difference between two retained readings, and `display day|week|month|year [AGE]` for a completed period. Age 1 is the newest.

On a writable meter, **Consumer display → Review display reset** clears the four historical periods after confirmation. Each period fills from the reset time. The register and meter profile retain their readings. From the terminal, use `clear-display CONFIRM UTC` with the current meter second from `show`.

For a restart test, pass `--listen 127.0.0.1:0 --profile-delay-ms 1500`. Read the assigned socket from `LISTEN` and stop the process at `PROFILE-READ` to interrupt a request. [Service walkthrough](../../site/content/guide/services.md) · [Meter model](../../crates/mme/)
