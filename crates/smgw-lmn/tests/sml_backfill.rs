//! SML packed profiles through the public API: decoded from real wire bytes.

use smgw_core::taf15::{Error, Record};
use smgw_lmn::{
    Counts,
    simulator::{SML_SOURCE, new_profile},
    sml::{
        ReadError,
        protocol::{
            Body, CloseResponse, Decoder, GetProfilePackResponse, NameList, Obis, OpenResponse,
            ProfileColumn, ProfileColumns, ProfilePeriod, ProfilePeriods, ProfileValue,
            ProfileValues, ServerId, SmlFile, SmlValue, Time, Unit, encode_frame, messages,
        },
        read_profile_pack,
    },
};

const PATH: [&[u8]; 1] = [&[1, 0, 99, 1, 0, 255]];
const COLUMNS: [ProfileColumn; 1] = [ProfileColumn {
    obis: Obis::ENERGY_IMPORT,
    unit: Unit::WH,
    scaler: -1,
}];

/// Encode an answer file with `values` at 0, 900 and 1800 s, frame it, and decode it
/// again the way the gateway does.
fn import(
    values: [u64; 3],
    history: &mut smgw_core::taf15::Profile<'static, 3>,
) -> Result<Counts, ReadError> {
    let cells = values.map(|v| [ProfileValue::new(SmlValue::Uint(v))]);
    let periods: Vec<_> = cells
        .iter()
        .zip([0, 900, 1800])
        .map(|(value, utc)| ProfilePeriod {
            val_time: Time::Timestamp(utc),
            status: 1,
            values: ProfileValues::from_slice(value),
            period_signature: None,
        })
        .collect();
    let server_id = ServerId::new(SML_SOURCE.server_id);
    let bodies = [
        Body::OpenResponse(OpenResponse {
            codepage: None,
            client_id: None,
            req_file_id: b"t",
            server_id,
            ref_time: None,
            sml_version: None,
        }),
        Body::GetProfilePackResponse(GetProfilePackResponse {
            server_id,
            act_time: Time::Timestamp(2000),
            reg_period: 900,
            tree_path: NameList::from_slice(&PATH),
            columns: ProfileColumns::from_slice(&COLUMNS),
            periods: ProfilePeriods::from_slice(&periods),
            rawdata: None,
            profile_signature: None,
        }),
        Body::CloseResponse(CloseResponse {
            global_signature: None,
        }),
    ];
    let mut payload = [0; 1024];
    let n = SmlFile {
        file_id: b"t",
        messages: &bodies,
    }
    .write(&mut payload)
    .unwrap();
    let mut wire = [0; 2048];
    let m = encode_frame(&payload[..n], &mut wire).unwrap();

    let mut decoder = Decoder::new([0u8; 1024]);
    let mut frame = Vec::new();
    decoder.push_slice(&wire[..m], |f| frame = f.unwrap().to_vec());
    let response = messages(&frame)
        .find_map(|m| match m.unwrap().body {
            Body::GetProfilePackResponse(r) => Some(r),
            _ => None,
        })
        .unwrap();
    read_profile_pack(&response, &SML_SOURCE, 0..=1800, history)
}

#[test]
fn decoded_wire_frames_fill_backfill_and_protect_the_history() {
    let mut history = new_profile(0).unwrap();
    assert_eq!(
        import([12_340, 12_355, 12_370], &mut history),
        Ok(Counts {
            inserted: 3,
            duplicates: 0
        })
    );
    assert_eq!(
        history.records().nth(1),
        Some(&Record {
            reference_utc: 900,
            measured_utc: 900,
            coefficient: 12_355,
            scale: -1,
            meter_status: Some(1),
        })
    );
    assert_eq!(
        import([12_340, 12_355, 12_370], &mut history),
        Ok(Counts {
            inserted: 0,
            duplicates: 3
        })
    );
    let kept: Vec<_> = history.records().copied().collect();
    assert_eq!(
        import([12_340, 12_356, 12_370], &mut history),
        Err(ReadError::Capture(Error::Conflict))
    );
    assert!(history.records().copied().eq(kept));
}
