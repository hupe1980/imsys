//! One read-only HTTP resource for the GWA and its loopback gateway simulator.
//!
//! The gateway initiates mutual TLS, then serves an HTTP request from its
//! commissioned administrator. Both sides own the deadline for the entire
//! connection. The local XML resource is a simulator contract, separate from
//! the BSI management resources and their VDE-defined schemas.

use crate::taf15::Record;
use openssl::x509::X509;
use smgw_sec::tls::TlsIdentity;
pub use smgw_sec::transport::{SecureStream, TlsEndpoint};
use std::{fs, io, path::Path};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

mod window;
mod xml;
pub use window::ProfileWindow;

/// Correlates a callback to the exact signed wake-up accepted by the simulator.
pub fn callback_id(signed_packet: &[u8]) -> [u8; 32] {
    openssl::sha::sha256(signed_packet)
}

/// Announce the attempt, authenticate the administrator and confirm the attempt inside TLS.
pub async fn connect_callback(
    endpoint: &TlsEndpoint,
    address: std::net::SocketAddr,
    id: [u8; 32],
    budget: std::time::Duration,
) -> io::Result<SecureStream> {
    smgw_sec::transport::check_loopback(address)?;
    tokio::time::timeout(budget, async {
        let mut tcp = tokio::net::TcpStream::connect(address).await?;
        tcp.write_all(&id).await?;
        let mut tls = endpoint.connect_socket(tcp, "gwa.test", budget).await?;
        tls.write_all(&id).await?;
        Ok(tls)
    })
    .await?
}

/// HTTP target for the fixture meter's registered 15-minute readings.
pub const PROFILE_PATH: &str = "/simulator/v1/meter-profile";

/// Synthetic DIN 43849 equipment identifier used by the simulator.
pub const FIXTURE_RECIPIENT: [u8; 9] = [0x0e, b'T', b'S', b'T', 0, 0, 0, 0, 1];

/// Parse a commissioned equipment identifier from 18 hexadecimal digits.
pub fn parse_recipient(hex: &str) -> io::Result<[u8; 9]> {
    if hex.len() != 18 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an 18-digit hexadecimal gateway ID",
        ));
    }
    let mut id = [0; 9];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte =
            u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("validated hexadecimal octet");
    }
    if !crate::wakeup::valid_recipient(&id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid gateway equipment identifier",
        ));
    }
    Ok(id)
}

/// Read a regular PEM fixture file within the maximum provisioning input size.
pub fn read_provisioned_pem(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    use std::io::Read;
    const MAX_PEM: u64 = 64 * 1024;
    let path = path.as_ref();
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular PEM file",
        ));
    }
    let mut pem = Vec::new();
    fs::File::open(path)?
        .take(MAX_PEM + 1)
        .read_to_end(&mut pem)?;
    if pem.len() as u64 > MAX_PEM {
        return Err(invalid("management PEM exceeds 64 KiB"));
    }
    Ok(pem)
}

fn read_peer_leaf(bundle: &Path) -> io::Result<X509> {
    Ok(X509::from_pem(&read_provisioned_pem(
        bundle.join("peer.chain.pem"),
    )?)?)
}

/// Read the commissioned gateway leaf pin from its administrator's bundle.
/// This needs only the peer certificate. An executing worker must compare its
/// loaded TLS endpoint's pin with the saved value before sending a wake-up.
pub fn peer_fingerprint(bundle: &Path) -> io::Result<[u8; 32]> {
    let peer = read_peer_leaf(bundle)?;
    smgw_sec::transport::leaf_fingerprint(&peer)
}

/// Load one role's TLS identity, dedicated management root and peer pin from
/// its own `management/gwa` or `management/smgw` credential bundle.
pub fn load_endpoint(bundle: &Path) -> io::Result<TlsEndpoint> {
    let identity = TlsIdentity::from_pem(
        &read_provisioned_pem(bundle.join("tls.chain.pem"))?,
        &read_provisioned_pem(bundle.join("tls.key.pem"))?,
    )?;
    let root = X509::from_pem(&read_provisioned_pem(bundle.join("root.pem"))?)?;
    let peer = read_peer_leaf(bundle)?;
    TlsEndpoint::from_identity(identity, &root, &peer)
}

const MAX_HEAD: usize = 2048;
const MAX_BODY: usize = 2048;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

async fn read_head(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while head.len() < MAX_HEAD {
        head.push(reader.read_u8().await?);
        if head.ends_with(b"\r\n\r\n") {
            return Ok(head);
        }
    }
    Err(invalid("management HTTP header exceeds 2048 bytes"))
}

fn header<'a>(headers: &[httparse::Header<'a>], name: &str) -> io::Result<Option<&'a [u8]>> {
    let mut matches = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let value = matches.next().map(|h| h.value);
    if matches.next().is_some() {
        return Err(invalid("duplicate management HTTP header"));
    }
    Ok(value)
}

fn length(headers: &[httparse::Header<'_>]) -> io::Result<Option<usize>> {
    if header(headers, "Transfer-Encoding")?.is_some()
        || header(headers, "Content-Encoding")?.is_some()
    {
        return Err(invalid(
            "management HTTP requires identity encoding and fixed framing",
        ));
    }
    header(headers, "Content-Length")?
        .map(|v| {
            let n = std::str::from_utf8(v)
                .ok()
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| *n <= MAX_BODY);
            n.ok_or_else(|| invalid("invalid management HTTP content length"))
        })
        .transpose()
}

/// Read a bodyless profile GET and validate its quarter-hour window.
pub async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<ProfileWindow> {
    let head = read_head(&mut BufReader::new(stream)).await?;
    let mut headers = [httparse::EMPTY_HEADER; 16];
    let mut request = httparse::Request::new(&mut headers);
    if request.parse(&head) != Ok(httparse::Status::Complete(head.len()))
        || request.version != Some(1)
        || request.method != Some("GET")
        || request.path != Some(PROFILE_PATH)
        || header(request.headers, "Host")? != Some(&b"smgw.test"[..])
        || length(request.headers)?.unwrap_or(0) != 0
    {
        return Err(invalid(
            "expected a bodyless GET of the commissioned meter profile",
        ));
    }
    let first = header(request.headers, "X-Profile-Start")?
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| invalid("expected a profile window start"))?;
    ProfileWindow::new(first)
}

/// Send the registered readings for the single commissioned fixture channel.
pub async fn write_profile(
    stream: &mut (impl AsyncWrite + Unpin),
    window: ProfileWindow,
    records: &[Record],
) -> io::Result<()> {
    let body = xml::encode(window, records)?;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await
}

/// Return a bodyless HTTP 503 identifying the requested window.
pub async fn write_unavailable(
    stream: &mut (impl AsyncWrite + Unpin),
    window: ProfileWindow,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 503 Service Unavailable\r\nX-Profile-Start: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        window.first()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await
}

/// A complete, validated management response from a commissioned gateway.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadOutcome {
    /// The full profile, including an empty successful result when applicable.
    Profile(Vec<Record>),
    /// The gateway explicitly returned the simulator's bodyless HTTP 503.
    MeterUnavailable,
}

/// Request the fixture resource from a mutually authenticated gateway. A meter
/// outage returns `NotConnected`; malformed frames or XML return `InvalidData`.
pub async fn request_profile(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    window: ProfileWindow,
) -> io::Result<Vec<Record>> {
    match request_profile_outcome(stream, window).await? {
        ReadOutcome::Profile(records) => Ok(records),
        ReadOutcome::MeterUnavailable => Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "gateway could not read its commissioned meter",
        )),
    }
}

/// Issue the read and distinguish a complete gateway report from transport errors.
/// A response can be trusted only when the caller authenticated the stream.
pub async fn request_profile_outcome(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    window: ProfileWindow,
) -> io::Result<ReadOutcome> {
    let request = format!(
        "GET {PROFILE_PATH} HTTP/1.1\r\nHost: smgw.test\r\nX-Profile-Start: {}\r\nAccept: application/xml\r\nConnection: close\r\n\r\n",
        window.first()
    );
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let mut reader = BufReader::new(stream);
    let head = read_head(&mut reader).await?;
    let mut headers = [httparse::EMPTY_HEADER; 16];
    let mut response = httparse::Response::new(&mut headers);
    if response.parse(&head) != Ok(httparse::Status::Complete(head.len()))
        || response.version != Some(1)
    {
        return Err(invalid("invalid management HTTP response"));
    }
    let len = length(response.headers)?
        .ok_or_else(|| invalid("expected management HTTP content length"))?;
    if response.code == Some(503)
        && len == 0
        && header(response.headers, "X-Profile-Start")?
            == Some(window.first().to_string().as_bytes())
    {
        return Ok(ReadOutcome::MeterUnavailable);
    }
    if response.code != Some(200)
        || header(response.headers, "Content-Type")? != Some(b"application/xml")
    {
        return Err(invalid("expected a successful management XML response"));
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    xml::decode(window, &body).map(ReadOutcome::Profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[tokio::test]
    async fn only_a_bounded_bodyless_read_of_the_fixture_is_accepted() {
        let head =
            format!("GET {PROFILE_PATH} HTTP/1.1\r\nHost: smgw.test\r\nX-Profile-Start: 0\r\n");
        let requests = [
            head.replace("X-Profile-Start: 0\r\n", "") + "\r\n",
            head.replace("Start: 0", "Start: 1") + "\r\n",
            head.clone() + "X-Profile-Start: 900\r\n\r\n",
            head.replace("GET ", "POST ") + "\r\n",
            head.replace(PROFILE_PATH, "/") + "\r\n",
            head.replace("smgw.test", "other.test") + "\r\n",
            head.clone() + "Host: smgw.test\r\n\r\n",
            head.clone() + "Transfer-Encoding: chunked\r\n\r\n",
            head.clone() + "Content-Length: 0\r\nContent-Length: 0\r\n\r\n",
            head.clone() + "Content-Length: 1\r\n\r\nx",
            head + "X-Fill: " + &"x".repeat(MAX_HEAD) + "\r\n\r\n",
        ];
        for request in requests {
            assert_eq!(
                read_request(&mut request.as_bytes())
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[tokio::test]
    async fn the_gwa_checks_response_framing_and_reports_meter_outage() {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\n";
        for (response, kind) in [
            (
                format!("{head}Content-Length: 2049\r\n\r\n"),
                io::ErrorKind::InvalidData,
            ),
            (
                format!("{head}Transfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n"),
                io::ErrorKind::InvalidData,
            ),
            (
                format!("{head}Content-Length: 2\r\n\r\nx"),
                io::ErrorKind::UnexpectedEof,
            ),
            (
                format!("{head}Content-Length: 1\r\n\r\nx"),
                io::ErrorKind::InvalidData,
            ),
            (
                "HTTP/1.1 503 Service Unavailable\r\nX-Profile-Start: 900\r\nContent-Length: 0\r\n\r\n".into(),
                io::ErrorKind::InvalidData,
            ),
            (
                "HTTP/1.1 503 Service Unavailable\r\nX-Profile-Start: 0\r\nContent-Length: 0\r\n\r\n".into(),
                io::ErrorKind::NotConnected,
            ),
        ] {
            let (mut gwa, mut gateway) = duplex(4096);
            let (result, ()) =
                tokio::join!(request_profile(&mut gwa, ProfileWindow::default()), async {
                    let mut scratch = [0; 512];
                    assert!(gateway.read(&mut scratch).await.unwrap() > 0);
                    gateway.write_all(response.as_bytes()).await.unwrap();
                    gateway.shutdown().await.unwrap();
                });
            assert_eq!(result.unwrap_err().kind(), kind);
        }
    }

    #[test]
    fn empty_response_still_identifies_its_window() {
        let window = ProfileWindow::new(900).unwrap();
        let xml = xml::encode(window, &[]).unwrap();
        assert!(xml::decode(window, xml.as_bytes()).unwrap().is_empty());
        assert!(xml::decode(ProfileWindow::default(), xml.as_bytes()).is_err());
        for first in [1, i64::MIN, i64::MAX, -62_167_220_100, 2_005_917_607_800] {
            assert!(ProfileWindow::new(first).is_err());
        }
    }

    #[test]
    fn profile_xml_checks_identity_and_preserves_original_measurement_fields() {
        let record = Record {
            reference_utc: 0,
            measured_utc: 2,
            coefficient: -12340,
            scale: -1,
            meter_status: None,
        };
        let xml = xml::encode(ProfileWindow::default(), &[record]).unwrap();
        assert_eq!(
            xml::decode(ProfileWindow::default(), xml.as_bytes()).unwrap(),
            [record]
        );
        for other in [
            xml.replace("fixture-meter", "another-meter"),
            xml.replace("Wh", "kWh"),
            xml.replace("firstUtc=\"0\"", "firstUtc=\"900\""),
            xml.replace("profile:1", "other:1"),
            xml.replace("referenceUtc=\"0\"", "referenceUtc=\"1\""),
            xml.replace("scale=\"-1\"", "scale=\"-256\""),
        ] {
            assert!(xml::decode(ProfileWindow::default(), other.as_bytes()).is_err());
        }
        assert!(xml::encode(ProfileWindow::default(), &[record, record]).is_err());
    }
}
