use super::std;
use crate::dlms::protocol::xdlms::Conformance;
#[cfg(feature = "loopback-meter")]
use crate::dlms::protocol::{
    codec::{Decode, Encode, SliceWriter},
    transport::wrapper::Header,
};

use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

pub(super) const SESSION_LIMIT: Duration = Duration::from_secs(4);
pub(super) const MAX_APDU: usize = 1024;
pub(super) const CLIENT_SAP: u16 = 0x10;
pub(super) const METER_SAP: u16 = 1;
pub(super) const READ_ONLY: Conformance = Conformance::GET
    .union(Conformance::SELECTIVE_ACCESS)
    .union(Conformance::BLOCK_TRANSFER_WITH_GET_OR_READ);

pub(super) fn loopback(addr: SocketAddr) -> io::Result<()> {
    if addr.ip().is_loopback() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "meter fixture requires loopback",
        ))
    }
}

/// A loopback TCP stream whose every read and write ends at one absolute deadline.
pub(super) struct Timed {
    socket: TcpStream,
    deadline: Instant,
}

impl Timed {
    pub(super) fn new(socket: TcpStream, deadline: Instant) -> io::Result<Self> {
        loopback(socket.local_addr()?)?;
        loopback(socket.peer_addr()?)?;
        socket.set_nodelay(true)?;
        Ok(Self { socket, deadline })
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "meter session deadline elapsed")
            })
    }

    /// Close both directions. The peer may already have closed after its last frame.
    pub(super) fn shutdown(&self) -> io::Result<()> {
        match self.socket.shutdown(std::net::Shutdown::Both) {
            Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
            result => result,
        }
    }
}

// Refresh the remaining time before every kernel read/write, including partial
// transfers inside read_exact/write_all. The deadline spans the entire session.
impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// The meter's side of the DLMS/COSEM wrapper (IEC 62056-47) over a [`Timed`]
/// stream. The gateway uses the upstream client transport, so roles stay apart.
#[cfg(feature = "loopback-meter")]
pub(super) struct Link {
    stream: Timed,
    local_sap: u16,
    peer_sap: u16,
}

#[cfg(feature = "loopback-meter")]
impl Link {
    pub(super) fn new(
        socket: TcpStream,
        deadline: Instant,
        local_sap: u16,
        peer_sap: u16,
    ) -> io::Result<Self> {
        Ok(Self {
            stream: Timed::new(socket, deadline)?,
            local_sap,
            peer_sap,
        })
    }
}

#[cfg(feature = "loopback-meter")]
impl Link {
    pub(super) fn send_apdu(&mut self, apdu: &[u8]) -> io::Result<()> {
        if apdu.is_empty() || apdu.len() > MAX_APDU {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid meter APDU size",
            ));
        }
        let header = Header::new(self.local_sap, self.peer_sap, apdu.len() as u16);
        let mut bytes = [0; Header::LEN];
        header
            .encode(&mut SliceWriter::new(&mut bytes))
            .map_err(io::Error::other)?;
        self.stream.write_all(&bytes)?;
        self.stream.write_all(apdu)
    }

    pub(super) fn recv_apdu(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut bytes = [0; Header::LEN];
        self.stream.read_exact(&mut bytes)?;
        let header = Header::from_bytes(&bytes).map_err(io::Error::other)?;
        let len = usize::from(header.length);
        if (header.source, header.destination) != (self.peer_sap, self.local_sap)
            || !(1..=MAX_APDU.min(buf.len())).contains(&len)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid meter wrapper ports or payload size",
            ));
        }
        self.stream.read_exact(&mut buf[..len])?;
        Ok(len)
    }
}
#[cfg(all(test, feature = "loopback-meter"))]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn wrapper_checks_direction_and_length_before_reading_payload() -> io::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        for header in [
            Header::new(CLIENT_SAP, METER_SAP, 1),
            Header::new(METER_SAP, CLIENT_SAP, 0),
            Header::new(METER_SAP, CLIENT_SAP, 17),
        ] {
            let socket = TcpStream::connect(listener.local_addr()?)?;
            let (mut meter, _) = listener.accept()?;
            let mut bytes = [0; Header::LEN];
            header.encode(&mut SliceWriter::new(&mut bytes)).unwrap();
            meter.write_all(&bytes)?;
            let mut link = Link::new(
                socket,
                Instant::now() + SESSION_LIMIT,
                CLIENT_SAP,
                METER_SAP,
            )?;
            assert_eq!(
                link.recv_apdu(&mut [0; 16]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        Ok(())
    }

    #[test]
    fn data_already_on_the_socket_cannot_extend_an_expired_session() -> io::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let socket = TcpStream::connect(listener.local_addr()?)?;
        let (mut meter, _) = listener.accept()?;
        meter.write_all(&[1])?;
        let mut stream = Timed::new(socket, Instant::now())?;
        assert_eq!(
            stream.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            stream.write(&[1]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    }
}
