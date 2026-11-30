//! The SML meter link: one request file and one answer file over loopback TCP.
//!
//! The gateway sends `OpenRequest`, `GetProfilePackRequest` and `CloseRequest`. The
//! meter answers with the commissioned packed profile or an `Attention`. Each frame
//! holds at most [`MAX_FRAME`] bytes, and the whole session ends at one deadline.

use super::{PROFILE, std, tcp::Timed};
#[cfg(feature = "loopback-client")]
use sml_kit::CloseRequest;
use sml_kit::{Body, Decoder, Error, SmlFile, Time, encode_frame};
use std::io::{self, Read, Write};

/// The fixture meter's SML server ID: electricity, manufacturer `IMS`, serial 1.
pub const SERVER_ID: &[u8] = b"\x0a\x01IMS\x00\x00\x00\x00\x01";
/// Largest unescaped SML file either side accepts.
pub(super) const MAX_FRAME: usize = 1024;
pub(super) const PROFILE_PATH: [&[u8]; 1] = [&PROFILE.0];

fn invalid(error: Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// Write one SML file as one transport frame.
pub(super) fn send(stream: &mut Timed, file_id: &[u8], bodies: &[Body<'_>]) -> io::Result<()> {
    let mut payload = [0; MAX_FRAME];
    let n = SmlFile {
        file_id,
        messages: bodies,
    }
    .write(&mut payload)
    .map_err(invalid)?;
    // Escaping can double a payload in the worst case, plus start, end and CRC.
    let mut frame = [0; 2 * MAX_FRAME + 16];
    let m = encode_frame(&payload[..n], &mut frame).map_err(invalid)?;
    stream.write_all(&frame[..m])?;
    stream.flush()
}

/// Read exactly one frame into `out` and return its payload length. A frame larger
/// than [`MAX_FRAME`], a CRC error or bytes after the frame end the session.
pub(super) fn receive(stream: &mut Timed, out: &mut [u8; MAX_FRAME]) -> io::Result<usize> {
    let mut decoder = Decoder::new([0u8; MAX_FRAME]);
    let mut chunk = [0; 256];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        for (i, &byte) in chunk[..n].iter().enumerate() {
            if let Some(payload) = decoder.push(byte).map_err(invalid)? {
                if i + 1 != n {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "bytes after the SML frame",
                    ));
                }
                out[..payload.len()].copy_from_slice(payload);
                return Ok(payload.len());
            }
        }
    }
}

#[cfg(feature = "loopback-client")]
pub(super) const CLOSE_REQUEST: Body<'static> = Body::CloseRequest(CloseRequest {
    global_signature: None,
});

pub(super) fn timestamp(utc: i64) -> io::Result<Time> {
    u32::try_from(utc).map(Time::Timestamp).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "SML timestamps cover 1970 to 2106",
        )
    })
}

#[cfg(feature = "loopback-meter")]
pub(super) mod meter {
    use super::*;
    use crate::simulator::{ENERGY, VirtualMeter};
    use sml_kit::{
        Attention, CloseResponse, GetProfilePackResponse, GetProfileRequest, NameList, Obis,
        OpenResponse, ProfileColumn, ProfileColumns, ProfilePeriod, ProfilePeriods, ProfileValue,
        ProfileValues, ServerId, SmlValue, Unit, messages,
    };
    use std::vec::Vec;

    /// `81 81 C7 C7 FE 03`: the request names an object the meter does not have.
    pub(in crate::simulator) const UNKNOWN_OBJECT: [u8; 6] = [0x81, 0x81, 0xC7, 0xC7, 0xFE, 0x03];
    const REGISTER: Obis = Obis(*ENERGY.as_bytes());
    const CLOSE_RESPONSE: Body<'static> = Body::CloseResponse(CloseResponse {
        global_signature: None,
    });

    const COLUMNS: [ProfileColumn; 1] = [ProfileColumn {
        obis: REGISTER,
        unit: Unit::WH,
        scaler: -1,
    }];

    /// The selected inclusive range, when the request names this meter and profile.
    fn selection(request: &GetProfileRequest<'_>) -> Option<(i64, i64)> {
        let server = request.server_id.map(|id| id.as_bytes());
        let mut path = request.tree_path.iter();
        let profile = matches!((path.next(), path.next()), (Some(Ok(p)), None) if p == PROFILE.0);
        let (Some(Time::Timestamp(begin)), Some(Time::Timestamp(end))) =
            (request.begin_time, request.end_time)
        else {
            return None;
        };
        (server == Some(SERVER_ID) && profile && request.objects.is_none() && begin <= end)
            .then_some((i64::from(begin), i64::from(end)))
    }

    /// Answer one request file from `history`. `on_profile_read` runs before a profile
    /// answer is written.
    pub(in crate::simulator) fn serve(
        stream: &mut Timed,
        history: &VirtualMeter,
        on_profile_read: impl FnOnce(),
    ) -> io::Result<()> {
        let mut request = [0; MAX_FRAME];
        let n = receive(stream, &mut request)?;
        let mut file_id: &[u8] = b"";
        let mut range = None;
        for message in messages(&request[..n]) {
            match message.map_err(invalid)?.body {
                Body::OpenRequest(open) => file_id = open.req_file_id,
                Body::GetProfilePackRequest(get) => range = selection(&get),
                _ => {}
            }
        }
        let server_id = ServerId::new(SERVER_ID);
        let open = Body::OpenResponse(OpenResponse {
            codepage: None,
            client_id: None,
            req_file_id: file_id,
            server_id,
            ref_time: None,
            sml_version: None,
        });
        let Some((begin, end)) = range else {
            let refusal = Body::Attention(Attention {
                server_id,
                number: &UNKNOWN_OBJECT,
                message: None,
                details: None,
            });
            return send(stream, file_id, &[open, refusal, CLOSE_RESPONSE]);
        };
        on_profile_read();
        let readings: Vec<_> = history
            .readings()
            .filter(|r| (begin..=end).contains(&r.utc))
            .collect();
        let values: Vec<_> = readings
            .iter()
            .map(|r| [ProfileValue::new(SmlValue::Uint(u64::from(r.import_dwh)))])
            .collect();
        let mut periods = Vec::with_capacity(readings.len());
        for (reading, value) in readings.iter().zip(&values) {
            periods.push(ProfilePeriod {
                val_time: timestamp(reading.utc)?,
                status: 1,
                values: ProfileValues::from_slice(value),
                period_signature: None,
            });
        }
        let profile = Body::GetProfilePackResponse(GetProfilePackResponse {
            server_id,
            act_time: timestamp(history.current().utc)?,
            reg_period: 900,
            tree_path: NameList::from_slice(&PROFILE_PATH),
            columns: ProfileColumns::from_slice(&COLUMNS),
            periods: ProfilePeriods::from_slice(&periods),
            rawdata: None,
            profile_signature: None,
        });
        send(stream, file_id, &[open, profile, CLOSE_RESPONSE])
    }
}

#[cfg(feature = "loopback-client")]
pub(super) mod gateway {
    use super::*;
    use crate::{
        Counts,
        simulator::SOURCE,
        sml::{
            Source,
            protocol::{GetProfileRequest, NameList, OpenRequest, ServerId, messages},
            read_profile_pack,
        },
    };
    use smgw_core::taf15::Profile;

    /// The fixture meter as an SML source.
    pub const SML_SOURCE: Source<'static> = Source {
        channel: SOURCE.channel,
        server_id: SERVER_ID,
        profile: sml_kit::Obis(PROFILE.0),
    };

    /// Request the destination window and import the packed answer atomically.
    pub(in crate::simulator) fn read<const N: usize>(
        stream: &mut Timed,
        destination: &mut Profile<'static, N>,
    ) -> io::Result<Counts> {
        let window = destination.window();
        let server_id = Some(ServerId::new(SERVER_ID));
        let file_id = b"gw";
        let request = [
            Body::OpenRequest(OpenRequest {
                codepage: None,
                client_id: b"smgw-sim",
                req_file_id: file_id,
                server_id,
                username: None,
                password: None,
                sml_version: None,
            }),
            Body::GetProfilePackRequest(GetProfileRequest {
                server_id,
                username: None,
                password: None,
                with_rawdata: None,
                begin_time: Some(timestamp(*window.start())?),
                end_time: Some(timestamp(*window.end())?),
                tree_path: NameList::from_slice(&PROFILE_PATH),
                objects: None,
                details: None,
            }),
            CLOSE_REQUEST,
        ];
        send(stream, file_id, &request)?;
        let mut answer = [0; MAX_FRAME];
        let n = receive(stream, &mut answer)?;
        stream.shutdown()?;
        let mut profile = None;
        for message in messages(&answer[..n]) {
            match message.map_err(invalid)?.body {
                Body::GetProfilePackResponse(r) if profile.is_none() => profile = Some(r),
                Body::GetProfilePackResponse(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the meter sent two profiles",
                    ));
                }
                Body::Attention(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "the meter refused the profile request",
                    ));
                }
                _ => {}
            }
        }
        let profile = profile
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no profile in answer"))?;
        read_profile_pack(&profile, &SML_SOURCE, window, destination).map_err(io::Error::other)
    }
}
