//! The loopback management transport both sides of the WAN share: commissioned
//! credential bundles, the gateway's callback after a signed wake-up, and the
//! bounded HTTP/1.1 framing of delivery orders, state reads and INFO-REPORT
//! posts.
//!
//! Every message has a fixed length (no chunking, no content coding) and a
//! bounded head and body. A deadline belongs to the caller.

use crate::device_info::XML_MEDIA_TYPE;
use crate::invalid;
use crate::trigger::{MAX_BYTES, MEDIA_TYPE, Refusal, Trigger};
use openssl::x509::X509;
use smgw_sec::tls::TlsIdentity;
pub use smgw_sec::transport::{SecureStream, TlsEndpoint};
use std::{fs, io, net::SocketAddr, path::Path, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// Media type of sealed INFO-REPORT content (CMS EnvelopedData around SignedData).
pub const SEALED_MEDIA_TYPE: &str = "application/pkcs7-mime; smime-type=enveloped-data";
pub use crate::MAX_SEALED;
/// Request target of the EMT's INFO-REPORT endpoint in this lab profile. The
/// EMT-API 2.0 target is defined in TR-03109-1 v2.0 Annex 2.
pub const INFO_REPORT_PATH: &str = "/info-report";
const MAX_HEAD: usize = 2048;

/// Correlates a callback to the exact signed wake-up the gateway accepted.
pub fn callback_id(signed_packet: &[u8]) -> [u8; 32] {
    openssl::sha::sha256(signed_packet)
}

/// Announce the attempt, authenticate the administrator and confirm the attempt inside TLS.
pub async fn connect_callback(
    endpoint: &TlsEndpoint,
    address: SocketAddr,
    id: [u8; 32],
    budget: Duration,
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

/// Read a regular PEM file within the provisioning input bound.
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
        return Err(invalid("provisioned PEM exceeds 64 KiB"));
    }
    Ok(pem)
}

/// Read the first certificate of a provisioned PEM chain.
pub fn read_leaf(path: impl AsRef<Path>) -> io::Result<X509> {
    Ok(X509::from_pem(&read_provisioned_pem(path)?)?)
}

/// The commissioned peer's leaf pin from a role's credential bundle.
pub fn peer_fingerprint(bundle: &Path) -> io::Result<[u8; 32]> {
    let peer = read_leaf(bundle.join("peer.chain.pem"))?;
    smgw_sec::transport::leaf_fingerprint(&peer)
}

/// Load one role's TLS identity, dedicated root and peer pin from its
/// `management/gwa` or `management/smgw` credential bundle.
pub fn load_endpoint(bundle: &Path) -> io::Result<TlsEndpoint> {
    load_pinned(
        &bundle.join("tls.chain.pem"),
        &bundle.join("tls.key.pem"),
        &bundle.join("root.pem"),
        &bundle.join("peer.chain.pem"),
    )
}

/// Load a TLS identity pinned to one peer leaf under a dedicated root.
pub fn load_pinned(chain: &Path, key: &Path, root: &Path, peer: &Path) -> io::Result<TlsEndpoint> {
    let identity =
        TlsIdentity::from_pem(&read_provisioned_pem(chain)?, &read_provisioned_pem(key)?)?;
    let (root, peer) = (read_leaf(root)?, read_leaf(peer)?);
    TlsEndpoint::from_identity(identity, &root, &peer)
}

/// What a gateway answered to a delivery order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The gateway accepted the order and delivers to its EMT.
    Accepted,
    /// The gateway refused with a `cor:error`.
    Refused(Refusal),
}

/// What the gateway read from its administrator.
#[derive(Debug)]
pub enum Incoming {
    /// A delivery order.
    Order(Trigger),
    /// A `GET` of one of the gateway's own objects, by path and query. The
    /// administrator may send another request after the answer.
    Read(String),
    /// A well-framed request whose operation or XML the gateway refuses.
    Malformed,
}

struct Message {
    code: Option<u16>,
    method: Option<String>,
    path: Option<String>,
    content_type: Option<Vec<u8>>,
    body: Vec<u8>,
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

fn length(headers: &[httparse::Header<'_>], max: usize) -> io::Result<usize> {
    if header(headers, "Transfer-Encoding")?.is_some()
        || header(headers, "Content-Encoding")?.is_some()
    {
        return Err(invalid(
            "management HTTP requires identity encoding and fixed framing",
        ));
    }
    match header(headers, "Content-Length")? {
        None => Ok(0),
        Some(v) => std::str::from_utf8(v)
            .ok()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| *n <= max)
            .ok_or_else(|| invalid("invalid management HTTP content length")),
    }
}

async fn read_message(
    stream: &mut (impl AsyncRead + Unpin),
    request: bool,
    max: usize,
) -> io::Result<Message> {
    let mut reader = BufReader::new(stream);
    let head = read_head(&mut reader).await?;
    let mut headers = [httparse::EMPTY_HEADER; 16];
    let (complete, version, code, method, path) = if request {
        let mut r = httparse::Request::new(&mut headers);
        let status = r.parse(&head);
        (
            status,
            r.version,
            None,
            r.method.map(str::to_owned),
            r.path.map(str::to_owned),
        )
    } else {
        let mut r = httparse::Response::new(&mut headers);
        let status = r.parse(&head);
        (status, r.version, r.code, None, None)
    };
    if complete != Ok(httparse::Status::Complete(head.len())) || version != Some(1) {
        return Err(invalid("invalid management HTTP message"));
    }
    let headers: Vec<_> = headers
        .iter()
        .take_while(|h| !h.name.is_empty())
        .copied()
        .collect();
    let len = length(&headers, max)?;
    let content_type = header(&headers, "Content-Type")?.map(<[u8]>::to_vec);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    Ok(Message {
        code,
        method,
        path,
        content_type,
        body,
    })
}

async fn write_request(
    stream: &mut (impl AsyncWrite + Unpin),
    method: &str,
    path: &str,
    host: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

async fn write_status(
    stream: &mut (impl AsyncWrite + Unpin),
    code: u16,
    content_type: Option<&str>,
    body: &[u8],
) -> io::Result<()> {
    let reason = match code {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        413 => "Content Too Large",
        _ => "Internal Server Error",
    };
    let mut head = format!("HTTP/1.1 {code} {reason}\r\n");
    if let Some(kind) = content_type {
        head.push_str(&format!("Content-Type: {kind}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

/// Administrator: send a delivery order on an authenticated stream and read the answer.
pub async fn send_order(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    order: &Trigger,
) -> io::Result<Answer> {
    write_request(
        stream,
        order.method(),
        &order.path(),
        "smgw.test",
        MEDIA_TYPE,
        order.body().as_bytes(),
    )
    .await?;
    let answer = read_message(stream, false, MAX_BYTES).await?;
    match answer.code {
        Some(code) if code == order.accepted_status() && answer.body.is_empty() => {
            Ok(Answer::Accepted)
        }
        Some(400..=599) if answer.content_type.as_deref() == Some(MEDIA_TYPE.as_bytes()) => {
            Refusal::parse(&answer.body).map(Answer::Refused)
        }
        _ => Err(invalid("unexpected answer to a delivery order")),
    }
}

/// Administrator: read one object, at most `max` bytes, and leave the stream
/// open for the next request.
pub async fn get_object(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    path: &str,
    max: usize,
) -> io::Result<Result<Vec<u8>, Refusal>> {
    if !path.starts_with('/') || !path.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid("invalid object path"));
    }
    let head =
        format!("GET {path} HTTP/1.1\r\nHost: smgw.test\r\nAccept: {XML_MEDIA_TYPE}\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await?;
    let answer = read_message(stream, false, max).await?;
    let kind = answer.content_type.as_deref();
    match answer.code {
        Some(200) if kind == Some(XML_MEDIA_TYPE.as_bytes()) => Ok(Ok(answer.body)),
        Some(400..=599) if kind == Some(MEDIA_TYPE.as_bytes()) => {
            Refusal::parse(&answer.body).map(Err)
        }
        _ => Err(invalid("unexpected answer to an object read")),
    }
}

/// Gateway: answer an [`Incoming::Read`] and keep the stream open.
pub async fn write_object(stream: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {XML_MEDIA_TYPE}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

/// Gateway: read one request from its administrator. Bad framing is an error;
/// a framed request that is neither a delivery order nor a read is `Malformed`.
pub async fn read_order(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Incoming> {
    let message = read_message(stream, true, MAX_BYTES).await?;
    if message.method.as_deref() == Some("GET") && message.body.is_empty() {
        return Ok(message.path.map_or(Incoming::Malformed, Incoming::Read));
    }
    if message.content_type.as_deref() != Some(MEDIA_TYPE.as_bytes()) {
        return Ok(Incoming::Malformed);
    }
    let (Some(method), Some(path)) = (message.method, message.path) else {
        return Ok(Incoming::Malformed);
    };
    Ok(Trigger::parse(&method, &path, &message.body)
        .map(Incoming::Order)
        .unwrap_or(Incoming::Malformed))
}

/// Gateway: answer an order.
pub async fn write_answer(
    stream: &mut (impl AsyncWrite + Unpin),
    order: Option<&Trigger>,
    answer: &Answer,
) -> io::Result<()> {
    match answer {
        Answer::Accepted => {
            let code = order.map_or(200, Trigger::accepted_status);
            write_status(stream, code, None, &[]).await
        }
        Answer::Refused(refusal) => {
            let code = if *refusal == Refusal::malformed() {
                400
            } else {
                500
            };
            write_status(stream, code, Some(MEDIA_TYPE), refusal.encode().as_bytes()).await
        }
    }
}

async fn post_sealed(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    path: &str,
    host: &str,
    sealed: &[u8],
) -> io::Result<u16> {
    if sealed.len() > MAX_SEALED {
        return Err(invalid("sealed delivery exceeds its bound"));
    }
    write_request(stream, "POST", path, host, SEALED_MEDIA_TYPE, sealed).await?;
    read_message(stream, false, 0)
        .await?
        .code
        .ok_or_else(|| invalid("missing status"))
}

async fn read_sealed(stream: &mut (impl AsyncRead + Unpin), path: &str) -> io::Result<Vec<u8>> {
    let message = read_message(stream, true, MAX_SEALED).await?;
    if message.method.as_deref() != Some("POST")
        || message.path.as_deref() != Some(path)
        || message.content_type.as_deref() != Some(SEALED_MEDIA_TYPE.as_bytes())
        || message.body.is_empty()
    {
        return Err(invalid("expected a sealed delivery"));
    }
    Ok(message.body)
}

/// Gateway: post a sealed delivery to the EMT's INFO-REPORT endpoint and return the status.
pub async fn post_info_report(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    sealed: &[u8],
) -> io::Result<u16> {
    post_sealed(stream, INFO_REPORT_PATH, "emt.test", sealed).await
}

/// EMT: read one INFO-REPORT post. Answer with [`answer_sealed`].
pub async fn read_info_report(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    read_sealed(stream, INFO_REPORT_PATH).await
}

/// Receiver of a sealed delivery: answer `204` on acceptance or the given status.
pub async fn answer_sealed(stream: &mut (impl AsyncWrite + Unpin), code: u16) -> io::Result<()> {
    write_status(stream, code, None, &[]).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ProfileWindow,
        trigger::{Profile, Taf},
    };
    use tokio::io::duplex;

    fn order() -> Trigger {
        Trigger::historic(
            Profile::new(Taf::Taf7, "taf7-1").unwrap(),
            ProfileWindow::new(900).unwrap(),
        )
    }

    #[tokio::test]
    async fn an_order_and_each_answer_cross_the_stream() {
        for answer in [
            Answer::Accepted,
            Answer::Refused(Refusal::meter_unavailable()),
            Answer::Refused(Refusal::malformed()),
        ] {
            let (mut gwa, mut gateway) = duplex(16 * 1024);
            let expected = answer.clone();
            let sent_order = order();
            let (sent, ()) = tokio::join!(send_order(&mut gwa, &sent_order), async {
                let Incoming::Order(received) = read_order(&mut gateway).await.unwrap() else {
                    panic!("expected an order")
                };
                assert_eq!(received, order());
                write_answer(&mut gateway, Some(&received), &answer)
                    .await
                    .unwrap();
            });
            assert_eq!(sent.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn bad_framing_and_foreign_requests_are_refused() {
        let body = order().body();
        let head = |extra: &str| {
            format!(
                "POST {} HTTP/1.1\r\nHost: smgw.test\r\nContent-Type: {MEDIA_TYPE}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
                order().path(),
                body.len()
            )
        };
        for request in [
            head("Transfer-Encoding: chunked\r\n"),
            head("Content-Length: 1\r\n"),
            head(&format!("X-Fill: {}\r\n", "x".repeat(MAX_HEAD))),
        ] {
            let mut request = request.as_bytes();
            assert!(read_order(&mut request).await.is_err());
        }
        let foreign = head("").replace(MEDIA_TYPE, "application/xml");
        let mut foreign = foreign.as_bytes();
        assert!(matches!(
            read_order(&mut foreign).await.unwrap(),
            Incoming::Malformed
        ));
        let wrong = head("").replacen(
            "methods/requestHistoricMeterReadings",
            "methods/onDemandReadout",
            1,
        );
        let mut wrong = wrong.as_bytes();
        assert!(matches!(
            read_order(&mut wrong).await.unwrap(),
            Incoming::Malformed
        ));
    }

    #[tokio::test]
    async fn sealed_bytes_cross_unchanged_and_oversize_is_refused() {
        let sealed = vec![7u8; 1000];
        let (mut gateway, mut emt) = duplex(64 * 1024);
        let (status, received) = tokio::join!(post_info_report(&mut gateway, &sealed), async {
            let bytes = read_info_report(&mut emt).await.unwrap();
            answer_sealed(&mut emt, 204).await.unwrap();
            bytes
        });
        assert_eq!((status.unwrap(), received), (204, sealed));
        let (mut gateway, _emt) = duplex(64 * 1024);
        assert!(
            post_info_report(&mut gateway, &vec![0; MAX_SEALED + 1])
                .await
                .is_err()
        );
    }
}
