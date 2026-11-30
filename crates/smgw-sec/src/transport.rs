//! Pinned mutual TLS over loopback for the smart meter gateway simulators.
//!
//! The synthetic CLS and management sessions use a TLS 1.2 Brainpool profile.
//! Each endpoint receives its own identity, trusted root and expected peer leaf.

use crate::tls::TlsIdentity;
use ::openssl::hash::MessageDigest;
use ::openssl::ssl::{
    Ssl, SslContext, SslMethod, SslOptions, SslSessionCacheMode, SslVerifyMode, SslVersion,
};
use ::openssl::x509::X509Ref;
use std::{io, net::SocketAddr, pin::Pin, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_openssl::SslStream;
/// A mutually authenticated simulator TLS connection.
pub type SecureStream = SslStream<TcpStream>;

/// A mutual TLS endpoint with a dedicated trust anchor and an exact peer leaf pin.
pub struct TlsEndpoint {
    context: SslContext,
    pin: [u8; 32],
}

impl TlsEndpoint {
    /// Configure mutual TLS with a provisioned local signing identity, a dedicated
    /// trust anchor and an exact peer leaf pin. The handshake verifies the chain
    /// and certificate purpose before accepting the pinned peer.
    pub fn from_identity(
        identity: TlsIdentity,
        trust_anchor: &X509Ref,
        peer_leaf: &X509Ref,
    ) -> io::Result<Self> {
        let pin = leaf_fingerprint(peer_leaf)?;
        let mut context = identity.into_context_builder(SslMethod::tls())?;
        context.set_min_proto_version(Some(SslVersion::TLS1_2))?;
        context.set_max_proto_version(Some(SslVersion::TLS1_2))?;
        context.set_groups_list("brainpoolP256r1")?;
        context.set_cipher_list("ECDHE-ECDSA-AES128-GCM-SHA256")?;
        context.set_options(
            SslOptions::NO_RENEGOTIATION | SslOptions::NO_TICKET | SslOptions::NO_COMPRESSION,
        );
        context.set_session_cache_mode(SslSessionCacheMode::OFF);
        context.cert_store_mut().add_cert(trust_anchor.to_owned())?;
        context.set_verify_depth(2);
        context.set_verify_callback(
            SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT,
            move |valid, chain| {
                valid
                    && (chain.error_depth() != 0
                        || chain.current_cert().is_some_and(|leaf| {
                            leaf_fingerprint(leaf).is_ok_and(|seen| seen == pin)
                        }))
            },
        );
        Ok(Self {
            context: context.build(),
            pin,
        })
    }

    /// The SHA-256 certificate fingerprint captured by this endpoint's verification callback.
    pub fn peer_fingerprint(&self) -> [u8; 32] {
        self.pin
    }

    /// Dials the literal loopback address and sends SNI within one setup budget.
    pub async fn connect(
        &self,
        address: SocketAddr,
        sni: &str,
        budget: Duration,
    ) -> io::Result<SslStream<TcpStream>> {
        check_loopback(address)?;
        timeout(budget, async {
            self.connect_socket(TcpStream::connect(address).await?, sni, budget)
                .await
        })
        .await?
    }

    /// Start pinned client TLS on an already connected simulator socket.
    pub async fn connect_socket(
        &self,
        tcp: TcpStream,
        sni: &str,
        budget: Duration,
    ) -> io::Result<SecureStream> {
        check_loopback(tcp.peer_addr()?)?;
        check_server_name(sni)?;
        let mut ssl = Ssl::new(&self.context)?;
        ssl.set_hostname(sni)?;
        let mut tls = SslStream::new(ssl, tcp)?;
        timeout(budget, Pin::new(&mut tls).connect())
            .await?
            .map_err(io::Error::other)?;
        Ok(tls)
    }

    /// Accepts a mutually authenticated TLS session on an existing loopback socket.
    pub async fn accept(
        &self,
        tcp: TcpStream,
        budget: Duration,
    ) -> io::Result<SslStream<TcpStream>> {
        check_loopback(tcp.local_addr()?)?;
        check_loopback(tcp.peer_addr()?)?;
        let mut tls = SslStream::new(Ssl::new(&self.context)?, tcp)?;
        timeout(budget, Pin::new(&mut tls).accept())
            .await?
            .map_err(io::Error::other)?;
        Ok(tls)
    }
}

/// Compute the leaf pin used when commissioning a loopback TLS endpoint.
pub fn leaf_fingerprint(leaf: &X509Ref) -> io::Result<[u8; 32]> {
    let digest = leaf.digest(MessageDigest::sha256())?;
    digest.as_ref().try_into().map_err(io::Error::other)
}

/// Validate a configured simulator address before any connection or bind.
pub fn check_loopback(address: SocketAddr) -> io::Result<()> {
    if address.ip().is_loopback() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the simulator requires a loopback address",
        ))
    }
}

/// Validate a DNS name used for TLS SNI or a simulator route.
pub fn check_server_name(name: &str) -> io::Result<()> {
    let valid = name.len() <= 253
        && name.parse::<std::net::IpAddr>().is_err()
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if valid {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a DNS name for TLS SNI",
        ))
    }
}
