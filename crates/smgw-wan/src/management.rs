//! Read a gateway's state and logs on its authenticated callback: the exchange
//! to pass to [`CommissionedGateway::exchange`](crate::gwa::CommissionedGateway::exchange).
//!
//! A read is all or nothing. The first refused, oversized or foreign object
//! ends it, so a caller never holds half a state.

use crate::device_info::{self, DeviceInfo, decode_device_info};
use crate::state::{
    FirmwareUpdate, Log, LogQuery, MAX_LOG_ENTRIES, Meters, Object, SecurityModule, TimeSync,
    decode_firmware_update, decode_log, decode_meters, decode_security_module, decode_time_sync,
};
use crate::transport::get_object;
use crate::trigger::Refusal;
use std::io;
use tokio::io::{AsyncRead, AsyncWrite};

/// What a gateway reports about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayState {
    /// Manufacturer and firmware.
    pub device: DeviceInfo,
    /// The gateway's view of its clock.
    pub time_sync: TimeSync,
    /// What its security module holds.
    pub security_module: SecurityModule,
    /// The firmware update process.
    pub firmware_update: FirmwareUpdate,
    /// The wM-Bus meters it sees.
    pub meters: Meters,
}

fn decoded<T, E>(result: Result<T, E>) -> io::Result<T>
where
    E: std::error::Error + Send + Sync + 'static,
{
    result.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

macro_rules! get {
    ($stream:expr, $path:expr, $max:expr) => {
        match get_object($stream, &decoded($path)?, $max).await? {
            Ok(body) => body,
            Err(refusal) => return Ok(Err(refusal)),
        }
    };
}

/// Read every state object of `logical_device` (`<smgw_id>.sm`).
pub async fn read_state(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    logical_device: &str,
) -> io::Result<Result<GatewayState, Refusal>> {
    let d = logical_device;
    let device = get!(stream, device_info::path(d), device_info::MAX_XML_BYTES);
    let device = decoded(decode_device_info(&device, d))?;
    let body = get!(
        stream,
        Object::TimeSync.path(d),
        Object::TimeSync.max_bytes()
    );
    let time_sync = decoded(decode_time_sync(&body, d))?;
    let body = get!(
        stream,
        Object::SecurityModule.path(d),
        Object::SecurityModule.max_bytes()
    );
    let security_module = decoded(decode_security_module(&body, d))?;
    let body = get!(
        stream,
        Object::FirmwareUpdate.path(d),
        Object::FirmwareUpdate.max_bytes()
    );
    let firmware_update = decoded(decode_firmware_update(&body, d))?;
    let body = get!(stream, Object::Meters.path(d), Object::Meters.max_bytes());
    let meters = decoded(decode_meters(&body, d))?;
    Ok(Ok(GatewayState {
        device,
        time_sync,
        security_module,
        firmware_update,
        meters,
    }))
}

/// Read the next page of a log, from record `from_index` on, oldest first. A
/// page of [`MAX_LOG_ENTRIES`] means there may be more.
pub async fn read_log(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    log: Object,
    logical_device: &str,
    from_index: u64,
) -> io::Result<Result<Log, Refusal>> {
    let query = LogQuery {
        from_index: Some(from_index),
        count: Some(MAX_LOG_ENTRIES as u32),
    };
    let body = get!(stream, query.path(log, logical_device), log.max_bytes());
    let page = decoded(decode_log(&body, log, logical_device))?;
    // Records are stored by number, so a page must move forward from its query.
    let mut next = from_index;
    for entry in &page.entries {
        if entry.record < next {
            return Err(crate::invalid("log records are out of order"));
        }
        next = entry.record + 1;
    }
    Ok(Ok(page))
}
