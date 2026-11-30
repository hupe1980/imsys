use super::{
    ENERGY, ID, MEASURED, PROFILE, Protocol, STATUS, sml, std,
    tcp::{CLIENT_SAP, MAX_APDU, METER_SAP, READ_ONLY, SESSION_LIMIT, Timed, loopback},
};
use crate::dlms::{
    BlockingReader, BudgetedTransport, ClockRange, Counts, Source,
    protocol::{
        client::{Client, ClientConfig, ClientError},
        security::RustCryptoProvider,
        transport::WrapperTransport,
    },
    read_profile,
};
use core::num::NonZeroUsize;
use smgw_core::taf15::{self, Capture, Channel, Period, Profile};
use std::{
    io,
    net::{SocketAddr, TcpStream},
    time::Instant,
};

/// Meter metadata shared by the fixture and its reader.
pub const SOURCE: Source<'static> = Source {
    channel: Channel {
        meter_id: ID,
        obis: *ENERGY.as_bytes(),
        unit: "Wh",
    },
    profile: PROFILE,
    measured_time: Some(MEASURED),
    status: Some(STATUS),
};

/// Start the simulator's three-slot import-energy history at the selected reference second.
pub fn new_profile(first_utc: i64) -> Result<Profile<'static, 3>, taf15::Error> {
    Profile::new(
        "import-energy",
        SOURCE.channel,
        Period::QuarterHour,
        first_utc,
    )
}

/// Import the destination’s three quarter-hour slots over a new, four-second loopback session.
/// An error, including a failed DLMS release or an SML refusal, preserves the entire destination.
pub fn read_meter(
    address: SocketAddr,
    protocol: Protocol,
    destination: &mut Profile<'static, 3>,
) -> io::Result<Counts> {
    loopback(address)?;
    if destination.channel() != SOURCE.channel
        || destination.period() != smgw_core::taf15::Period::QuarterHour
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected the commissioned simulation channel and period",
        ));
    }
    let deadline = Instant::now() + SESSION_LIMIT;
    let socket = TcpStream::connect_timeout(&address, SESSION_LIMIT)?;
    if protocol == Protocol::Sml {
        return sml::gateway::read(&mut Timed::new(socket, deadline)?, destination);
    }
    let window = destination.window();
    let range = ClockRange::from_unix(*window.start(), *window.end()).map_err(io::Error::other)?;
    let mut received = Profile::<3>::new(
        "import-energy",
        SOURCE.channel,
        destination.period(),
        *window.start(),
    )
    .map_err(io::Error::other)?;
    loopback(socket.peer_addr()?)?;
    // Ports and length are checked on the header, and one deadline bounds the session.
    let mut link =
        WrapperTransport::over(socket, CLIENT_SAP, METER_SAP)?.with_max_apdu(MAX_APDU as u16);
    link.set_deadline(Some(deadline));
    let budget = BudgetedTransport::new(link, NonZeroUsize::new(256).unwrap());
    let config = ClientConfig {
        max_pdu_size: 64,
        conformance: READ_ONLY,
        ..ClientConfig::default()
    };
    let mut client =
        Client::<_, RustCryptoProvider>::connect(budget, config, RustCryptoProvider::default())
            .map_err(io::Error::other)?
            .with_response_capacity(MAX_APDU);
    let mut scratch = [0; MAX_APDU];
    let mut reader = BlockingReader::new(SOURCE.channel.meter_id, &mut client, &mut scratch);
    read_profile(&mut reader, &SOURCE, range, &mut received).map_err(io::Error::other)?;
    // Commit only after the meter confirmed a normal release.
    client.release().map_err(|error| match error {
        ClientError::Io(error) => error,
        other => io::Error::other(other),
    })?;
    destination.capture_batch(|batch| {
        let mut counts = Counts {
            inserted: 0,
            duplicates: 0,
        };
        for record in received.records() {
            match batch
                .capture(SOURCE.channel, *record)
                .map_err(io::Error::other)?
            {
                Capture::Inserted => counts.inserted += 1,
                Capture::Duplicate => counts.duplicates += 1,
            }
        }
        Ok(counts)
    })
}
