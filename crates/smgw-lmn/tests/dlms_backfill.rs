//! Batch integrity across the public reader interface.

use smgw_core::taf15::{self, Channel, Period, Profile, Record};
use smgw_lmn::dlms::{
    AttributeReader, ClockRange, ReadError, RowError, Source,
    protocol::{
        Obis,
        axdr::{Data, DateTime, Unit},
        codec::{Decode, Encode, SliceWriter, Writer},
        cosem::CaptureObject,
        xdlms::{AttributeDescriptor, SelectiveAccess},
    },
    read_profile,
};

const ENERGY: Obis = Obis::new(1, 0, 1, 8, 0, 255);
const CHANNEL: Channel = Channel {
    meter_id: "meter-A",
    obis: *ENERGY.as_bytes(),
    unit: "Wh",
};
const SOURCE: Source = Source {
    channel: CHANNEL,
    profile: Obis::new(1, 0, 99, 1, 0, 255),
    measured_time: None,
    status: None,
};

/// A meter with an ordinary two-row page. Each fault changes one response.
#[derive(Clone, Copy, Default, PartialEq)]
enum Change {
    #[default]
    None,
    ReorderAtClose,
    ScaleAtClose,
    RefuseAtClose,
    WrongPeriod,
    WrongUnit,
    LoseIdentityAtClose,
}

struct Reader {
    id: &'static str,
    calls: usize,
    change: Change,
    data: [u8; 128],
    second_minute: u8,
}

impl Reader {
    fn new(change: Change) -> Self {
        Self {
            id: CHANNEL.meter_id,
            calls: 0,
            change,
            data: [0; 128],
            second_minute: 15,
        }
    }
}

impl AttributeReader for Reader {
    type Error = &'static str;

    fn meter_id(&self) -> &str {
        self.id
    }

    fn get(
        &mut self,
        attr: AttributeDescriptor,
        selection: Option<SelectiveAccess<'_>>,
    ) -> Result<Data<'_>, Self::Error> {
        self.calls += 1;
        // Metadata surrounds exactly one selective buffer read.
        let closing = self.calls > 4;
        if closing && self.change == Change::RefuseAtClose {
            return Err("meter disconnected");
        }
        if closing && self.change == Change::LoseIdentityAtClose {
            self.id = "meter-B";
        }
        let mut w = SliceWriter::new(&mut self.data);
        match (attr.class_id, attr.instance_id, attr.attribute_id) {
            (7, name, 3) if name == SOURCE.profile => {
                let mut columns = [CaptureObject::clock(), CaptureObject::new(3, ENERGY, 2, 0)];
                if closing && self.change == Change::ReorderAtClose {
                    columns.reverse();
                }
                w.write_bytes(&[1, 2]).unwrap();
                for col in columns {
                    col.encode(&mut w).unwrap();
                }
            }
            (7, name, 4) if name == SOURCE.profile => {
                return Ok(Data::DoubleLongUnsigned(
                    if self.change == Change::WrongPeriod {
                        300
                    } else {
                        900
                    },
                ));
            }
            (3, ENERGY, 3) => {
                let scale = if closing && self.change == Change::ScaleAtClose {
                    1
                } else {
                    0
                };
                let unit = if self.change == Change::WrongUnit {
                    Unit::WATT
                } else {
                    Unit::WATT_HOUR
                };
                w.write_bytes(&[2, 2, 15, scale, 22, unit.0]).unwrap();
            }
            (7, name, 2) if name == SOURCE.profile => {
                assert_eq!(selection.unwrap().selector, 1);
                w.write_bytes(&[1, 2]).unwrap();
                for (minute, watt_hours) in [(0, 10), (self.second_minute, 20)] {
                    w.write_bytes(&[2, 2]).unwrap();
                    Data::DateTime(DateTime::from_civil(1970, 1, 1, 0, minute, 0, 0).unwrap())
                        .encode(&mut w)
                        .unwrap();
                    Data::Unsigned(watt_hours).encode(&mut w).unwrap();
                }
            }
            _ => return Err("unexpected attribute"),
        }
        Ok(Data::from_bytes(w.finish()).unwrap())
    }
}

fn range() -> ClockRange {
    ClockRange::from_unix(0, 900).unwrap()
}
fn window() -> Profile<'static, 3> {
    Profile::new("history", CHANNEL, Period::QuarterHour, 0).unwrap()
}

#[test]
fn foreign_source_and_out_of_window_selection_issue_no_reads() {
    let mut dst = window();
    let mut reader = Reader::new(Change::None);
    reader.id = "meter-B";
    assert_eq!(
        read_profile(&mut reader, &SOURCE, range(), &mut dst),
        Err(ReadError::WrongSource)
    );
    reader.id = CHANNEL.meter_id;
    let wrong = Source {
        channel: Channel {
            unit: "varh",
            ..CHANNEL
        },
        ..SOURCE
    };
    assert_eq!(
        read_profile(&mut reader, &wrong, range(), &mut dst),
        Err(ReadError::WrongSource)
    );
    let outside = ClockRange::from_unix(900, 1801).unwrap();
    assert_eq!(
        read_profile(&mut reader, &SOURCE, outside, &mut dst),
        Err(ReadError::Window)
    );
    assert_eq!(reader.calls, 0);
    assert_eq!(dst.records().count(), 0);
}

#[test]
fn metadata_changes_and_service_errors_restore_original_slots() {
    let original = Record {
        reference_utc: 1800,
        measured_utc: 1801,
        coefficient: 37,
        scale: -2,
        meter_status: Some(7),
    };
    for (change, error) in [
        (Change::ReorderAtClose, ReadError::MetadataChanged),
        (Change::ScaleAtClose, ReadError::MetadataChanged),
        (
            Change::RefuseAtClose,
            ReadError::Reader("meter disconnected"),
        ),
        (Change::WrongPeriod, ReadError::Period),
        (Change::WrongUnit, ReadError::Row(RowError::ScalerUnit)),
        (Change::LoseIdentityAtClose, ReadError::WrongSource),
    ] {
        let mut dst = window();
        dst.capture(CHANNEL, original).unwrap();
        let mut reader = Reader::new(change);
        assert_eq!(
            read_profile(&mut reader, &SOURCE, range(), &mut dst),
            Err(error)
        );
        assert_eq!(dst.records().copied().collect::<Vec<_>>(), [original]);
        assert_eq!(dst.missing().collect::<Vec<_>>(), [0, 900]);
        let ok = read_profile(&mut Reader::new(Change::None), &SOURCE, range(), &mut dst).unwrap();
        assert_eq!((ok.inserted, ok.duplicates), (2, 0));
    }
}

#[test]
fn rejected_second_row_rolls_back_first_insertion() {
    let mut dst = window();
    let original = Record {
        reference_utc: 900,
        measured_utc: 900,
        coefficient: 5,
        scale: 0,
        meter_status: None,
    };
    dst.capture(CHANNEL, original).unwrap();
    for (second_minute, error) in [
        (15, RowError::Capture(taf15::Error::Conflict)),
        (30, RowError::OutsideRange),
        (1, RowError::Capture(taf15::Error::UnexpectedSlot)),
    ] {
        let mut reader = Reader::new(Change::None);
        reader.second_minute = second_minute;
        assert_eq!(
            read_profile(&mut reader, &SOURCE, range(), &mut dst),
            Err(ReadError::Row(error))
        );
        assert_eq!(dst.records().copied().collect::<Vec<_>>(), [original]);
        assert_eq!(dst.missing().collect::<Vec<_>>(), [0, 1800]);
    }
}
