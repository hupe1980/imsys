//! Read a synthetic SML meter's packed profile into TAF 15 over loopback TCP.
//!
//! The meter answers three reads: one with a missing quarter-hour, one with the slot
//! filled, and one with a revised value that the gateway must refuse.

use smgw_lmn::simulator::{History, Protocol, new_profile, read_meter, serve_meter};
use std::{error::Error, net::TcpListener, thread};

fn main() -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let meter = thread::spawn(move || -> std::io::Result<()> {
        for history in [History::Gap, History::Filled, History::Revised] {
            serve_meter(listener.accept()?.0, Protocol::Sml, history.meter(), |_| {})?;
        }
        Ok(())
    });

    let mut history = new_profile(0)?;
    let first = read_meter(address, Protocol::Sml, &mut history)?;
    let missing = history.missing().next().ok_or("expected a missing slot")?;
    if (first.inserted, first.duplicates, missing) != (2, 0, 900) {
        return Err("unexpected initial history".into());
    }
    println!(
        "Initial read: {} records, missing slot {missing} UTC s",
        first.inserted
    );

    let backfill = read_meter(address, Protocol::Sml, &mut history)?;
    if (backfill.inserted, backfill.duplicates) != (1, 2) {
        return Err("unexpected backfill result".into());
    }
    println!(
        "Backfill: {} inserted, {} duplicates.",
        backfill.inserted, backfill.duplicates
    );

    let kept: Vec<_> = history.records().copied().collect();
    let revised = read_meter(address, Protocol::Sml, &mut history);
    if revised.is_ok() || !history.records().copied().eq(kept.iter().copied()) {
        return Err("conflicting reread did not preserve the history".into());
    }
    let slot = kept[1];
    println!(
        "Conflict rejected: {}. Slot {} retains {}.{} Wh, status {}.",
        revised.unwrap_err(),
        slot.reference_utc,
        slot.coefficient / 10,
        slot.coefficient % 10,
        slot.meter_status.unwrap_or_default()
    );
    meter.join().map_err(|_| "meter thread panicked")??;
    Ok(())
}
