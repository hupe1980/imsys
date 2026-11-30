#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

mod callback;
pub mod device_info;
pub use callback::CallbackListener;
pub use smgw::management::{
    FIXTURE_RECIPIENT, ProfileWindow, ReadOutcome, parse_recipient, peer_fingerprint,
};
use smgw::management::{TlsEndpoint, load_endpoint, read_provisioned_pem, request_profile_outcome};
pub use smgw::taf15::Record;
use smgw::wakeup::{WakeUpPrefix, valid_recipient};
use smgw_sec::{openssl::BrainpoolP256SigningKey, transport::check_loopback};
use std::sync::Arc;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio::{
    net::{TcpListener, UdpSocket},
    time::timeout,
};

/// The administrator's signing identity and commissioned gateway for one job target.
pub struct CommissionedGateway {
    recipient: [u8; 9],
    endpoint: Arc<TlsEndpoint>,
    signer: BrainpoolP256SigningKey,
}

impl CommissionedGateway {
    /// Load the administrator's TLS identity, expected gateway leaf and wake-up key.
    pub fn load(bundle: &Path, recipient: [u8; 9]) -> io::Result<Self> {
        if !valid_recipient(&recipient) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid gateway recipient",
            ));
        }
        Ok(Self {
            recipient,
            endpoint: Arc::new(load_endpoint(bundle)?),
            signer: BrainpoolP256SigningKey::from_pem(&read_provisioned_pem(
                bundle.join("wakeup.key.pem"),
            )?)?,
        })
    }

    /// The gateway identifier used in the signed wake-up.
    pub fn recipient(&self) -> [u8; 9] {
        self.recipient
    }

    /// The SHA-256 leaf fingerprint the TLS handshake enforces for this instance.
    pub fn peer_fingerprint(&self) -> [u8; 32] {
        self.endpoint.peer_fingerprint()
    }

    fn packet(&self, timestamp: i64) -> io::Result<[u8; 108]> {
        let prefix = WakeUpPrefix::new(self.recipient, timestamp)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (r, s) = self.signer.sign(prefix.as_bytes())?;
        Ok(prefix.with_p256_signature(&r, &s))
    }

    /// Dispatch using a listener shared by independently commissioned gateways.
    pub async fn read_shared(
        &self,
        listener: &CallbackListener,
        wakeup: SocketAddr,
        timestamp: i64,
        window: ProfileWindow,
    ) -> io::Result<ReadOutcome> {
        let packet = self.packet(timestamp)?;
        let id = smgw::management::callback_id(&packet);
        let (_registration, rx) = listener.arm(id, self.endpoint.clone())?;
        budget(async {
            send(&packet, wakeup).await?;
            let mut tls = rx
                .await
                .map_err(|_| io::Error::other("callback listener closed"))?;
            request_profile_outcome(&mut tls, window).await
        })
        .await
    }

    /// Bind the callback listener before dispatching. The caller can now report the
    /// port and reserve a fresh wake-up timestamp before calling [`ReadExchange::read`].
    pub async fn bind(
        &self,
        listen: SocketAddr,
        wakeup: SocketAddr,
    ) -> io::Result<ReadExchange<'_>> {
        check_loopback(listen)?;
        check_loopback(wakeup)?;
        if wakeup.port() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a bound gateway wake-up port",
            ));
        }
        let listener = TcpListener::bind(listen).await?;
        Ok(ReadExchange {
            gateway: self,
            listener,
            wakeup,
        })
    }
}

/// A one-shot read with a bound callback listener.
pub struct ReadExchange<'a> {
    gateway: &'a CommissionedGateway,
    listener: TcpListener,
    wakeup: SocketAddr,
}

impl ReadExchange<'_> {
    /// The bound callback address, including the port the operating system assigned.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Dispatch a signed wake-up and request one profile over the gateway's callback.
    /// The twelve-second network deadline covers all callback attempts and the read.
    /// A rejected handshake is reported to the caller and leaves the read pending.
    pub async fn read(
        self,
        timestamp: i64,
        window: ProfileWindow,
        mut on_rejected: impl FnMut(&io::Error),
    ) -> io::Result<ReadOutcome> {
        let packet = self.gateway.packet(timestamp)?;
        let id = smgw::management::callback_id(&packet);
        budget(async {
            send(&packet, self.wakeup).await?;
            loop {
                let (mut tcp, _) = self.listener.accept().await?;
                let authenticate = async {
                    let mut hint = [0; 32];
                    tcp.read_exact(&mut hint).await?;
                    if hint != id {
                        return Err(io::Error::other("unrecognized callback attempt"));
                    }
                    callback::authenticate(&self.gateway.endpoint, tcp, id).await
                };
                match timeout(Duration::from_secs(2), authenticate)
                    .await
                    .map_err(io::Error::from)
                    .and_then(|r| r)
                {
                    Ok(mut tls) => return request_profile_outcome(&mut tls, window).await,
                    Err(error) => on_rejected(&error),
                }
            }
        })
        .await
    }
}

async fn send(packet: &[u8], wakeup: SocketAddr) -> io::Result<()> {
    check_loopback(wakeup)?;
    let source = if wakeup.is_ipv4() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    };
    UdpSocket::bind(SocketAddr::new(source, 0))
        .await?
        .send_to(packet, wakeup)
        .await?;
    Ok(())
}
async fn budget<T>(operation: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(Duration::from_secs(12), operation)
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "management read timed out waiting for the commissioned gateway",
            )
        })?
}
