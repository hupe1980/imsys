//! Exercise the public gateway and direct adapter APIs in one consumer.
#![cfg(feature = "lmn")]

use smgw::{lmn::dlms, taf15};
use smgw_lmn::dlms::protocol::{
    Obis,
    axdr::Data,
    xdlms::{AttributeDescriptor, SelectiveAccess},
};

struct Disconnected;

impl dlms::AttributeReader for Disconnected {
    type Error = &'static str;

    fn meter_id(&self) -> &str {
        "meter"
    }

    fn get(
        &mut self,
        _: AttributeDescriptor,
        _: Option<SelectiveAccess<'_>>,
    ) -> Result<Data<'_>, Self::Error> {
        Err("disconnected")
    }
}

#[test]
fn direct_reader_accepts_a_gateway_profile() {
    let channel = taf15::Channel {
        meter_id: "meter",
        obis: [1, 0, 1, 8, 0, 255],
        unit: "Wh",
    };
    let mut profile =
        taf15::Profile::<1>::new("history", channel, taf15::Period::QuarterHour, 0).unwrap();
    let source = dlms::Source {
        channel,
        profile: Obis::new(1, 0, 99, 1, 0, 255),
        measured_time: None,
        status: None,
    };
    let range = dlms::ClockRange::from_unix(0, 0).unwrap();
    assert_eq!(
        smgw_lmn::dlms::read_profile(&mut Disconnected, &source, range, &mut profile),
        Err(dlms::ReadError::Reader("disconnected")),
    );
    assert!(profile.missing().eq([0]));
}
