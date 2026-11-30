//! Record an authenticated OMS gas telegram and reject the ones a gateway must not trust.
//!
//! Frames and keys are the published OMS Vol. 2 Annex N Release E examples.

use smgw_core::taf15::{Channel, Period, Profile};
use smgw_lmn::{
    Slot,
    mbus::{
        Source, capture_telegram,
        protocol::{
            Address, Manufacturer, Medium, Quantity, Unit,
            oms::Key,
            wireless::{self, Format},
        },
    },
};
use std::error::Error;

const MODE_7: &str = "434493157856341233038C2075900F002C25B30A000021924D4F2FB66E017A75002007109058475F4BC91DF878B80A1B0F98B629024AAC727942BFC549233C0140829B93";
const MODE_5: &str = "2E44931578563412330333637A2A0020255923C95AAA26D1B2E7493BC2AD013EC4A6F6D3529B520EDFF0EA6DEFC955B29D6D69EBF3EC8A";
const HOUR: i64 = 1_212_271_200;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn main() -> Result<(), Box<dyn Error>> {
    let source = Source {
        channel: Channel {
            meter_id: "gas-12345678",
            obis: [7, 0, 3, 0, 0, 255],
            unit: "m³",
        },
        meter: Address {
            manufacturer: Manufacturer::from_letters(*b"ELS").ok_or("manufacturer")?,
            id: [0x78, 0x56, 0x34, 0x12],
            version: 0,
            medium: Medium::GAS,
        },
    };
    let mut history = Profile::<24>::new("gas-volume", source.channel, Period::Hour, HOUR)?;
    let slot = Slot {
        reference_utc: HOUR,
        received_utc: HOUR + 600,
    };
    let mut buf = [0; 512];

    let key = Key::from_hex("000102030405060708090A0B0C0D0E0F").ok_or("key")?;
    let raw = hex(MODE_7);
    let (telegram, _) = wireless::open(&raw, Format::Stripped, &key, &mut buf)?.ok_or("short")?;
    let accepted = capture_telegram(&telegram.app, &source, slot, None, &mut history)?;
    let record = history.records().next().ok_or("no record")?;
    let volume = Quantity {
        mantissa: record.coefficient,
        exponent: record.scale,
        unit: Some(Unit::M3),
    };
    println!("accepted mode 7  · counter {} · {volume}", accepted.counter);
    // Store `accepted.counter` with the history. The same telegram is now a replay.
    let replay = capture_telegram(
        &telegram.app,
        &source,
        slot,
        Some(accepted.counter),
        &mut history,
    );
    println!("rejected replay  · {}", replay.unwrap_err());

    let key = Key::from_hex("0102030405060708090A0B0C0D0E0F11").ok_or("key")?;
    let raw = hex(MODE_5);
    let (telegram, _) = wireless::open(&raw, Format::A, &key, &mut buf)?.ok_or("short")?;
    let next = Slot {
        reference_utc: HOUR + 3600,
        received_utc: HOUR + 3600,
    };
    let mode5 = capture_telegram(
        &telegram.app,
        &source,
        next,
        Some(accepted.counter),
        &mut history,
    );
    println!("rejected mode 5  · {}", mode5.unwrap_err());

    let mut tampered = hex(MODE_7);
    *tampered.last_mut().ok_or("empty")? ^= 1;
    let key = Key::from_hex("000102030405060708090A0B0C0D0E0F").ok_or("key")?;
    let opened = wireless::open(&tampered, Format::Stripped, &key, &mut buf);
    println!(
        "rejected tamper  · {}",
        opened.err().ok_or("tampered telegram opened")?
    );
    println!(
        "history          · {} of 24 hourly slots filled",
        history.records().count()
    );
    Ok(())
}
