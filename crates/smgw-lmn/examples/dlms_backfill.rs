//! Read the registered history of one synthetic DLMS meter into TAF 15.
#[path = "dlms/meter.rs"]
mod meter;

use meter::{History, ID};
use smgw_core::taf15::{self, Period, Record};
use smgw_lmn::dlms::{BlockingReader, ClockRange, ReadError, RowError, read_profile};
use std::{cell::RefCell, error::Error, num::NonZeroUsize};

use smgw_lmn::simulator::{SOURCE, new_profile};

const BYTES_PER_GET: NonZeroUsize = NonZeroUsize::new(256).unwrap();

fn main() -> Result<(), Box<dyn Error>> {
    let mut history = new_profile(0)?;
    let meter_history = RefCell::new(History::Gap.meter());
    let mut client = meter::connect(&meter_history, BYTES_PER_GET)?;
    let mut scratch = [0; 1024];
    let mut reader = BlockingReader::new(ID, &mut client, &mut scratch);

    let full = ClockRange::from_unix(0, 1800)?;
    let first = read_profile(&mut reader, &SOURCE, full, &mut history)?;
    let missing = history.missing().next().ok_or("expected a missing slot")?;
    if (first.inserted, first.duplicates, missing) != (2, 0, 900) {
        return Err("unexpected initial history".into());
    }
    println!(
        "Initial read: {} records, missing slot {missing} UTC s",
        first.inserted
    );

    meter_history.replace(History::Filled.meter());
    let overlap = ClockRange::from_unix(missing, missing + Period::QuarterHour.seconds())?;
    let backfill = read_profile(&mut reader, &SOURCE, overlap, &mut history)?;
    let replay = read_profile(&mut reader, &SOURCE, overlap, &mut history)?;
    if (
        backfill.inserted,
        backfill.duplicates,
        replay.inserted,
        replay.duplicates,
    ) != (1, 1, 0, 2)
    {
        return Err("unexpected overlap or replay result".into());
    }
    println!(
        "Backfill: {} inserted, {} duplicate. Replay: {} duplicates.",
        backfill.inserted, backfill.duplicates, replay.duplicates
    );

    let original = Record {
        reference_utc: 900,
        measured_utc: 902,
        coefficient: 12_355,
        scale: -1,
        meter_status: Some(1),
    };
    meter_history.replace(History::Revised.meter());
    let changed = read_profile(&mut reader, &SOURCE, overlap, &mut history);
    if !matches!(
        changed,
        Err(ReadError::Row(RowError::Capture(taf15::Error::Conflict)))
    ) || history.records().nth(1) != Some(&original)
        || history.missing().next().is_some()
    {
        return Err("conflicting reread did not preserve the meter record".into());
    }
    client.release()?;
    println!("Conflict rejected. Slot 900 retains 1235.5 Wh, measured at 902 UTC s, status 1.");
    Ok(())
}
