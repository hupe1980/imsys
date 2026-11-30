use super::{
    ENERGY, ID, MEASURED, PROFILE, Protocol, STATUS, sml, std,
    tcp::{CLIENT_SAP, Link, MAX_APDU, METER_SAP, READ_ONLY, SESSION_LIMIT, Timed},
};
use crate::dlms::{
    ClockRange,
    clock::utc_clock,
    protocol::{
        axdr::{Data, DateTime, Unit},
        codec::{self, Encode, Writer},
        cosem::{AttributeAccess, CaptureObject},
        obis::Obis,
        security::RustCryptoProvider,
        server::{ObjectStore, Server, ServerConfig, ServerState, StoreResult},
        xdlms::{DataAccessResult, SelectiveAccess},
    },
};
use core::cell::RefCell;
use std::{io, net::TcpStream, time::Instant};

const COLUMNS: [CaptureObject; 4] = [
    STATUS,
    CaptureObject::new(3, ENERGY, 2, 0),
    CaptureObject::clock(),
    MEASURED,
];

/// Choose which source records the simulated meter reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    /// Only the opening register has been observed.
    Opening,
    /// The middle quarter-hour is missing.
    Gap,
    /// All three slots contain the original readings.
    Filled,
    /// The middle slot conflicts with its previously reported energy reading.
    Revised,
}

/// One day of quarter-hour observations, including the latest register.
pub type VirtualMeter = mme::Meter<'static, 96>;

impl History {
    /// Build a reproducible starting state, including a conflicting replay for gateway tests.
    pub fn meter(self) -> VirtualMeter {
        let mut meter = VirtualMeter::new(ID, 0, 12_340).unwrap();
        if self != Self::Opening {
            let middle = 15 + u32::from(self == Self::Revised);
            if self != Self::Gap {
                meter.advance(900, middle).unwrap();
            }
            meter
                .advance(1800, 12_370 - meter.current().import_dwh)
                .unwrap();
        }
        meter
    }
}

/// Read-only object store for the commissioned simulation profile.
pub struct Meter<'a> {
    history: &'a RefCell<VirtualMeter>,
    on_profile_read: Option<&'a dyn Fn()>,
}

impl<'a> Meter<'a> {
    /// Project the caller's current import register and history.
    pub fn new(history: &'a RefCell<VirtualMeter>) -> Self {
        Self {
            history,
            on_profile_read: None,
        }
    }
}

// Accept the fixture's inclusive, whole-row clock ranges.
fn clock_range(selection: Option<SelectiveAccess<'_>>) -> StoreResult<ClockRange> {
    let invalid = DataAccessResult::ScopeOfAccessViolated;
    let range = selection
        .filter(|s| s.selector == 1)
        .and_then(|s| s.parameters.as_structure())
        .filter(|s| s.len() == 4)
        .ok_or(invalid)?;
    let field = |i| range.get(i).map_err(|_| invalid);
    if CaptureObject::from_data(&field(0)?).map_err(|_| invalid)? != CaptureObject::clock()
        || !field(3)?.as_array().is_some_and(|a| a.is_empty())
    {
        return Err(invalid);
    }
    let time = |i| {
        let Data::OctetString(bytes) = field(i)? else {
            return Err(invalid);
        };
        Ok(DateTime::from_bytes(bytes.try_into().map_err(|_| invalid)?))
    };
    ClockRange::new(time(1)?, time(2)?).map_err(|_| invalid)
}

impl Meter<'_> {
    fn buffer(
        &self,
        selection: Option<SelectiveAccess<'_>>,
        w: &mut dyn Writer,
    ) -> StoreResult<()> {
        let range = clock_range(selection)?;
        if let Some(notify) = self.on_profile_read {
            notify();
        }
        let history = self.history.borrow();
        let rows = history.readings().filter(|r| range.contains(r.utc));
        let encode = || -> codec::Result<()> {
            w.write_u8(1)?; // A-XDR array
            w.write_length(rows.clone().count())?;
            for reading in rows {
                w.write_bytes(&[2, 4])?; // structure in capture-object order
                Data::Unsigned(1).encode(w)?;
                Data::DoubleLongUnsigned(reading.import_dwh).encode(w)?;
                // The simulator observes a scheduled reading two seconds after its grid time.
                for offset in [0, 2] {
                    let time = reading
                        .utc
                        .checked_add(offset)
                        .and_then(|utc| utc_clock(utc).ok())
                        .ok_or(codec::Error::new(codec::ErrorKind::InvalidValue, 0))?;
                    Data::OctetString(&time.to_bytes()).encode(w)?;
                }
            }
            Ok(())
        };
        encode().map_err(|_| DataAccessResult::OtherReason)
    }
}

impl ObjectStore for Meter<'_> {
    fn get_attribute(
        &self,
        class: u16,
        name: Obis,
        attr: i8,
        selection: Option<SelectiveAccess<'_>>,
        w: &mut dyn Writer,
    ) -> StoreResult<()> {
        if (class, name, attr) == (7, PROFILE, 2) {
            return self.buffer(selection, w);
        }
        if selection.is_some() {
            return Err(DataAccessResult::ScopeOfAccessViolated);
        }
        let encoded = match (class, name, attr) {
            (7, PROFILE, 3) => w
                .write_bytes(&[1, 4])
                .and_then(|()| COLUMNS.iter().try_for_each(|column| column.encode(w))),
            (7, PROFILE, 4) => Data::DoubleLongUnsigned(900).encode(w),
            (3, ENERGY, 2) => {
                Data::DoubleLongUnsigned(self.history.borrow().current().import_dwh).encode(w)
            }
            (3, ENERGY, 3) => w.write_bytes(&[2, 2, 0x0f, 0xff, 0x16, Unit::WATT_HOUR.0]),
            _ => return Err(DataAccessResult::ObjectUndefined),
        };
        encoded.map_err(|_| DataAccessResult::OtherReason)
    }

    fn attribute_access(&self, class: u16, name: Obis, attr: i8) -> AttributeAccess {
        match (class, name, attr) {
            (7, PROFILE, 2..=4) | (3, ENERGY, 2..=3) => AttributeAccess::READ,
            _ => AttributeAccess::empty(),
        }
    }
}

/// Serve one loopback session for up to four seconds: a public-client DLMS association
/// or one SML request. The caller owns the listener. The callback observes a selected
/// profile read and receives the session deadline.
pub fn serve_meter(
    socket: TcpStream,
    protocol: Protocol,
    history: VirtualMeter,
    on_profile_read: impl Fn(Instant),
) -> io::Result<()> {
    let deadline = Instant::now() + SESSION_LIMIT;
    if history.id() != ID {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected commissioned meter identity",
        ));
    }
    if protocol == Protocol::Sml {
        let mut stream = Timed::new(socket, deadline)?;
        sml::meter::serve(&mut stream, &history, || on_profile_read(deadline))?;
        return stream.shutdown();
    }
    let mut link = Link::new(socket, deadline, METER_SAP, CLIENT_SAP)?;
    let notify = || on_profile_read(deadline);
    let history = RefCell::new(history);
    let meter = Meter {
        history: &history,
        on_profile_read: Some(&notify),
    };
    let mut server = Server::<_, RustCryptoProvider>::new(
        ServerConfig {
            conformance: READ_ONLY,
            max_pdu_size: MAX_APDU as u16,
            ..ServerConfig::default()
        },
        meter,
        RustCryptoProvider::default(),
    );
    let mut request = [0; MAX_APDU];
    let mut reply = [0; MAX_APDU];
    while server.state() != ServerState::Closed {
        let len = link.recv_apdu(&mut request)?;
        let n = server
            .handle(&request[..len], &mut reply)
            .map_err(io::Error::other)?;
        if n > 0 {
            link.send_apdu(&reply[..n])?;
        }
    }
    Ok(())
}
