//! OMS gas telegrams against published vectors: OMS Vol. 2 Annex N Release E, frames as
//! printed there (test keys only).

use smgw_core::taf15::{Capture, Channel, Error, Period, Profile, Record};
use smgw_lmn::{
    Slot,
    mbus::{
        Accepted, ReadError, Source, capture_telegram,
        protocol::{
            Address, Manufacturer, Medium,
            oms::Key,
            sim::{Security, Telegram},
            wireless::{self, Format},
        },
    },
};

/// Annex N 2.3: mode 7, ELL and AFL with CMAC, message counter 2739, stripped of CRCs.
const MODE_7: &str = "434493157856341233038C2075900F002C25B30A000021924D4F2FB66E017A75002007109058475F4BC91DF878B80A1B0F98B629024AAC727942BFC549233C0140829B93";
const MODE_7_KEY: &str = "000102030405060708090A0B0C0D0E0F";
/// Annex N 2.1: mode 5, format A with CRCs. Confidential, not authenticated.
const MODE_5: &str = "2E44931578563412330333637A2A0020255923C95AAA26D1B2E7493BC2AD013EC4A6F6D3529B520EDFF0EA6DEFC955B29D6D69EBF3EC8A";
const MODE_5_KEY: &str = "0102030405060708090A0B0C0D0E0F11";

/// 2008-05-31T22:00:00Z, the slot the fixture fills.
const SLOT: i64 = 1_212_271_200;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn source() -> Source<'static> {
    Source {
        channel: Channel {
            meter_id: "gas-12345678",
            obis: [7, 0, 3, 0, 0, 255],
            unit: "m³",
        },
        meter: Address {
            manufacturer: Manufacturer::from_letters(*b"ELS").unwrap(),
            id: [0x78, 0x56, 0x34, 0x12],
            version: 0,
            medium: Medium::GAS,
        },
    }
}

fn history() -> Profile<'static, 24> {
    Profile::new("gas-volume", source().channel, Period::Hour, SLOT).unwrap()
}

fn slot(received_offset: i64) -> Slot {
    Slot {
        reference_utc: SLOT,
        received_utc: SLOT + received_offset,
    }
}

fn import(
    raw: &str,
    format: Format,
    key: &str,
    source: &Source<'_>,
    slot: Slot,
    last: Option<u32>,
    history: &mut Profile<'static, 24>,
) -> Result<Accepted, ReadError> {
    let raw = hex(raw);
    let mut buf = [0; 512];
    let (telegram, _) = wireless::open(&raw, format, &Key::from_hex(key).unwrap(), &mut buf)
        .unwrap()
        .unwrap();
    capture_telegram(&telegram.app, source, slot, last, history)
}

#[test]
fn an_authenticated_mode_7_telegram_fills_the_slot_with_its_counter() {
    let mut gas = history();
    let accepted = import(
        MODE_7,
        Format::Stripped,
        MODE_7_KEY,
        &source(),
        slot(600),
        Some(2738),
        &mut gas,
    )
    .unwrap();
    assert_eq!(
        accepted,
        Accepted {
            capture: Capture::Inserted,
            counter: 2739
        }
    );
    assert_eq!(
        gas.records().next(),
        Some(&Record {
            reference_utc: SLOT,
            measured_utc: SLOT + 600,
            coefficient: 2_850_427,
            scale: -2,
            meter_status: None,
        })
    );
}

// 032-lmn-sml-mbus/SR-001
#[test]
fn mode_5_is_rejected_even_with_the_correct_key() {
    let mut gas = history();
    assert_eq!(
        import(
            MODE_5,
            Format::A,
            MODE_5_KEY,
            &source(),
            slot(0),
            None,
            &mut gas
        ),
        Err(ReadError::Unauthenticated)
    );
    assert_eq!(gas.records().count(), 0);
}

// 032-lmn-sml-mbus/SR-001
#[test]
fn a_flipped_ciphertext_bit_or_a_missing_key_records_nothing() {
    let mut raw = hex(MODE_7);
    let last = raw.len() - 1;
    raw[last] ^= 1;
    let mut buf = [0; 512];
    let key = Key::from_hex(MODE_7_KEY).unwrap();
    assert!(wireless::open(&raw, Format::Stripped, &key, &mut buf).is_err());

    let raw = hex(MODE_7);
    let wrong = Key::from_hex(MODE_5_KEY).unwrap();
    assert!(wireless::open(&raw, Format::Stripped, &wrong, &mut buf).is_err());

    let mut gas = history();
    let none: [(Address, Key); 0] = [];
    let (telegram, _) = wireless::open(&raw, Format::Stripped, &none, &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        capture_telegram(&telegram.app, &source(), slot(0), None, &mut gas),
        Err(ReadError::Unauthenticated)
    );
    assert_eq!(gas.records().count(), 0);
}

// 032-lmn-sml-mbus/SR-002
#[test]
fn a_counter_that_does_not_rise_is_a_replay() {
    let mut gas = history();
    for last in [2739, 2740, u32::MAX] {
        assert_eq!(
            import(
                MODE_7,
                Format::Stripped,
                MODE_7_KEY,
                &source(),
                slot(0),
                Some(last),
                &mut gas
            ),
            Err(ReadError::Replay)
        );
    }
    assert_eq!(gas.records().count(), 0);
}

// 032-lmn-sml-mbus/SR-003
#[test]
fn another_meter_channel_or_slot_is_rejected() {
    let mut gas = history();
    let other = Source {
        meter: Address {
            id: [0x79, 0x56, 0x34, 0x12],
            ..source().meter
        },
        ..source()
    };
    let water = Source {
        meter: Address {
            medium: Medium::WATER,
            ..source().meter
        },
        ..source()
    };
    for meter in [other, water] {
        assert_eq!(
            import(
                MODE_7,
                Format::Stripped,
                MODE_7_KEY,
                &meter,
                slot(0),
                None,
                &mut gas
            ),
            Err(ReadError::WrongSource)
        );
    }
    for received in [-1, 3600] {
        assert_eq!(
            import(
                MODE_7,
                Format::Stripped,
                MODE_7_KEY,
                &source(),
                slot(received),
                None,
                &mut gas
            ),
            Err(ReadError::Slot)
        );
    }
    let mut electricity = Profile::<24>::new(
        "import",
        Channel {
            meter_id: "gas-12345678",
            obis: [1, 0, 1, 8, 0, 255],
            unit: "Wh",
        },
        Period::QuarterHour,
        SLOT,
    )
    .unwrap();
    assert_eq!(
        import(
            MODE_7,
            Format::Stripped,
            MODE_7_KEY,
            &source(),
            slot(0),
            None,
            &mut electricity
        ),
        Err(ReadError::WrongSource)
    );
    assert_eq!(gas.records().count(), 0);
}

#[test]
fn a_different_reading_for_a_filled_slot_conflicts() {
    let mut gas = history();
    import(
        MODE_7,
        Format::Stripped,
        MODE_7_KEY,
        &source(),
        slot(0),
        None,
        &mut gas,
    )
    .unwrap();
    // The same reading timed later in the slot is a different record.
    assert_eq!(
        import(
            MODE_7,
            Format::Stripped,
            MODE_7_KEY,
            &source(),
            slot(1),
            None,
            &mut gas
        ),
        Err(ReadError::Capture(Error::Conflict))
    );
    assert_eq!(gas.records().count(), 1);
}

// Telegrams below are written with `mbus_kit::sim`. A round trip proves only that writer
// and decoder agree; the Annex N frames above are the independent evidence, and the
// writer reproduces them byte for byte upstream.

/// A simulated gas meter's telegram with `records`, `security` and an optional
/// plaintext `tail`, opened with its key the way the gateway does.
fn simulated(
    security: Security,
    records: &[u8],
    tail: &[u8],
    slot: Slot,
    last: Option<u32>,
    history: &mut Profile<'static, 24>,
) -> Result<Accepted, ReadError> {
    let key = Key::new([0x2B; 16]);
    let telegram = Telegram {
        tail,
        ..Telegram::new(source().meter, security, records)
    };
    let mut radio = [0; 256];
    let n = telegram.write(&key, Format::A, &mut radio).unwrap();
    let mut buf = [0; 512];
    let (opened, _) = wireless::open(&radio[..n], Format::A, &key, &mut buf)
        .unwrap()
        .unwrap();
    capture_telegram(&opened.app, &source(), slot, last, history)
}

/// DIF 04 (32-bit integer, instantaneous, storage 0), VIF 13 (volume in litres).
fn litres(value: u32) -> [u8; 6] {
    let [a, b, c, d] = value.to_le_bytes();
    [0x04, 0x13, a, b, c, d]
}

fn hour(n: i64) -> Slot {
    Slot {
        reference_utc: SLOT + 3600 * n,
        received_utc: SLOT + 3600 * n + 120,
    }
}

#[test]
fn a_simulated_meter_with_rising_counters_fills_one_slot_per_hour() {
    let mut gas = history();
    let mut last = None;
    for n in 0..3 {
        let counter = 41 + n as u32;
        let security = if n == 1 {
            Security::Mode10 { counter }
        } else {
            Security::Mode7 { counter, mac: true }
        };
        let accepted = simulated(
            security,
            &litres(1_250 * (n as u32 + 1)),
            &[],
            hour(n),
            last,
            &mut gas,
        )
        .unwrap();
        assert_eq!(accepted.counter, counter);
        last = Some(accepted.counter);
    }
    let volumes: Vec<_> = gas.records().map(|r| (r.coefficient, r.scale)).collect();
    assert_eq!(volumes, [(1_250, -3), (2_500, -3), (3_750, -3)]);
}

// 032-lmn-sml-mbus/SR-001
#[test]
fn encryption_without_a_mac_or_an_unprotected_tail_is_not_a_reading() {
    for security in [
        Security::Plain,
        Security::Mode5,
        Security::Mode7 {
            counter: 9,
            mac: false,
        },
    ] {
        let mut gas = history();
        assert_eq!(
            simulated(security, &litres(1_250), &[], hour(0), None, &mut gas),
            Err(ReadError::Unauthenticated)
        );
        assert_eq!(gas.records().count(), 0);
    }

    // The MAC covers the tail too: a second volume register there makes the reading
    // ambiguous, and one only there is protected like the rest.
    let mac = Security::Mode7 {
        counter: 9,
        mac: true,
    };
    let mut gas = history();
    assert_eq!(
        simulated(mac, &litres(1_250), &litres(9_999), hour(0), None, &mut gas),
        Err(ReadError::Register)
    );
    assert_eq!(gas.records().count(), 0);
    let status = [0x01, 0xFD, 0x17, 0x00]; // error flags, not a volume
    assert!(simulated(mac, &status, &litres(1_250), hour(0), None, &mut gas).is_ok());
    assert_eq!(gas.records().next().map(|r| r.coefficient), Some(1_250));
}
