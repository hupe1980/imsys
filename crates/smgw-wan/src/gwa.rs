//! The administrator's side of the WAN: sign a wake-up, take the gateway's
//! pinned callback, and run one exchange on it (TR-03109-1 v2.0, WKS.MANAGEMENT).
//!
//! A [`CallbackListener`] accepts callbacks for many independently pinned
//! gateways on one loopback address and hands each to the exchange whose
//! signed wake-up it confirms. A [`CommissionedGateway`] holds one gateway's
//! recipient, pinned TLS endpoint and the administrator's wake-up key. The
//! exchange itself is yours: a delivery order with [`send_order`], or any
//! sequence of WAN-API requests on the authenticated stream. The values a
//! gateway delivers go to its EMT, never through here (§2.2.3).
//!
//! The whole exchange, wake-up to last answer, runs under [`BUDGET`].
use crate::transport::{
    Answer, SecureStream, TlsEndpoint, callback_id, load_endpoint, read_provisioned_pem, send_order,
};
use crate::trigger::Trigger;
use smgw_core::wakeup::{WakeUpPrefix, valid_recipient};
use smgw_sec::{openssl::BrainpoolP256SigningKey, transport::check_loopback};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream, UdpSocket},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

/// The network budget of one exchange: wake-up, callback and every answer.
pub const BUDGET: Duration = Duration::from_secs(12);
/// Callbacks a listener authenticates at once.
const MAX_HANDSHAKES: usize = 32;
/// Exchanges a listener waits for at once.
const MAX_ARMED: usize = 64;

type Attempt = [u8; 32];
struct Pending {
    endpoint: Arc<TlsEndpoint>,
    connection: Mutex<Option<oneshot::Sender<SecureStream>>>,
}
type Armed = Arc<Mutex<HashMap<Attempt, Arc<Pending>>>>;

/// Removes an armed attempt when its exchange ends, however it ends.
struct Registration(Attempt, Armed);
impl Drop for Registration {
    fn drop(&mut self) {
        self.1.lock().unwrap().remove(&self.0);
    }
}

/// Accepts callbacks for many independently pinned gateways on one loopback
/// address. Each callback names the wake-up it answers; an unclaimed or
/// unauthenticated one is dropped after two seconds.
pub struct CallbackListener {
    address: SocketAddr,
    armed: Armed,
    task: JoinHandle<()>,
}

impl CallbackListener {
    /// Bind a commissioned loopback address once, before any exchange.
    pub async fn bind(address: SocketAddr) -> io::Result<Self> {
        check_loopback(address)?;
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let armed = Armed::default();
        let entries = armed.clone();
        let task = tokio::spawn(async move {
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = peers.join_next(), if !peers.is_empty() => {}
                    incoming = listener.accept(), if peers.len() < MAX_HANDSHAKES => {
                        let tcp = match incoming {
                            Ok((tcp, _)) => tcp,
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => {
                                // Out of descriptors or similar: back off, keep listening.
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                        };
                        let entries = entries.clone();
                        peers.spawn(async move {
                            let _ = timeout(Duration::from_secs(2), route(tcp, entries)).await;
                        });
                    }
                }
            }
        });
        Ok(Self {
            address,
            armed,
            task,
        })
    }

    /// The bound address, including a port assigned at bind time.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    fn arm(
        &self,
        id: Attempt,
        endpoint: Arc<TlsEndpoint>,
    ) -> io::Result<(Registration, oneshot::Receiver<SecureStream>)> {
        use std::collections::hash_map::Entry;
        let mut entries = self.armed.lock().unwrap();
        if entries.len() >= MAX_ARMED {
            return Err(io::Error::other("callback listener is busy"));
        }
        let Entry::Vacant(slot) = entries.entry(id) else {
            return Err(io::Error::other("duplicate callback attempt"));
        };
        let (tx, rx) = oneshot::channel();
        slot.insert(Arc::new(Pending {
            endpoint,
            connection: Mutex::new(Some(tx)),
        }));
        Ok((Registration(id, self.armed.clone()), rx))
    }
}

impl Drop for CallbackListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn route(mut tcp: TcpStream, armed: Armed) -> io::Result<()> {
    let mut id = [0; 32];
    tcp.read_exact(&mut id).await?;
    let pending = armed
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| io::Error::other("unclaimed callback"))?;
    let stream = authenticate(&pending.endpoint, tcp, id).await?;
    if let Some(tx) = pending.connection.lock().unwrap().take() {
        let _ = tx.send(stream);
    }
    Ok(())
}

/// Pinned mutual TLS, then the gateway confirms the wake-up inside it.
async fn authenticate(
    endpoint: &TlsEndpoint,
    tcp: TcpStream,
    id: Attempt,
) -> io::Result<SecureStream> {
    let mut stream = endpoint.accept(tcp, Duration::from_secs(2)).await?;
    let mut confirmed = [0; 32];
    stream.read_exact(&mut confirmed).await?;
    if confirmed != id {
        return Err(io::Error::other("callback does not confirm this wake-up"));
    }
    Ok(stream)
}

/// One commissioned gateway: its recipient, its pinned TLS endpoint and the
/// administrator's wake-up key.
pub struct CommissionedGateway {
    recipient: [u8; 9],
    endpoint: Arc<TlsEndpoint>,
    signer: BrainpoolP256SigningKey,
}

impl CommissionedGateway {
    /// Load a credential bundle: the administrator's TLS identity, the pinned
    /// gateway leaf and `wakeup.key.pem`. The pin is read once; a file changed
    /// later does not change this gateway's trust.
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

    /// The gateway's DIN 43863-5 equipment identifier.
    pub fn recipient(&self) -> [u8; 9] {
        self.recipient
    }

    /// The SHA-256 leaf fingerprint the TLS handshake enforces.
    pub fn peer_fingerprint(&self) -> [u8; 32] {
        self.endpoint.peer_fingerprint()
    }

    fn packet(&self, timestamp: i64) -> io::Result<[u8; 108]> {
        let prefix = WakeUpPrefix::new(self.recipient, timestamp)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (r, s) = self.signer.sign(prefix.as_bytes())?;
        Ok(prefix.with_p256_signature(&r, &s))
    }

    /// Wake the gateway at `timestamp` (strictly increasing per gateway; the
    /// gateway refuses a replay) and run `exchange` on its authenticated
    /// callback through a shared listener.
    pub async fn exchange<T>(
        &self,
        listener: &CallbackListener,
        wakeup: SocketAddr,
        timestamp: i64,
        exchange: impl AsyncFnOnce(&mut SecureStream) -> io::Result<T>,
    ) -> io::Result<T> {
        let packet = self.packet(timestamp)?;
        let (_registration, rx) = listener.arm(callback_id(&packet), self.endpoint.clone())?;
        budget(async {
            send(&packet, wakeup).await?;
            let mut tls = rx
                .await
                .map_err(|_| io::Error::other("callback listener closed"))?;
            exchange(&mut tls).await
        })
        .await
    }

    /// Send one delivery order and read the gateway's answer.
    pub async fn order(
        &self,
        listener: &CallbackListener,
        wakeup: SocketAddr,
        timestamp: i64,
        order: &Trigger,
    ) -> io::Result<Answer> {
        self.exchange(listener, wakeup, timestamp, async |tls| {
            send_order(tls, order).await
        })
        .await
    }

    /// Bind a one-shot callback listener, so the caller can report its port
    /// before waking the gateway with [`OneShot::exchange`].
    pub async fn bind(&self, listen: SocketAddr, wakeup: SocketAddr) -> io::Result<OneShot<'_>> {
        check_loopback(listen)?;
        check_loopback(wakeup)?;
        if wakeup.port() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a bound gateway wake-up port",
            ));
        }
        Ok(OneShot {
            gateway: self,
            listener: TcpListener::bind(listen).await?,
            wakeup,
        })
    }
}

/// One exchange on its own callback listener, as a command line uses it.
pub struct OneShot<'a> {
    gateway: &'a CommissionedGateway,
    listener: TcpListener,
    wakeup: SocketAddr,
}

impl OneShot<'_> {
    /// The bound callback address, including a port assigned at bind time.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Wake the gateway and run `exchange` on its callback. A rejected
    /// handshake is reported to `on_rejected` and the exchange keeps waiting.
    pub async fn exchange<T>(
        self,
        timestamp: i64,
        mut on_rejected: impl FnMut(&io::Error),
        exchange: impl AsyncFnOnce(&mut SecureStream) -> io::Result<T>,
    ) -> io::Result<T> {
        let packet = self.gateway.packet(timestamp)?;
        let id = callback_id(&packet);
        budget(async {
            send(&packet, self.wakeup).await?;
            let mut tls = loop {
                let (mut tcp, _) = self.listener.accept().await?;
                let attempt = async {
                    let mut hint = [0; 32];
                    tcp.read_exact(&mut hint).await?;
                    if hint != id {
                        return Err(io::Error::other("unrecognized callback attempt"));
                    }
                    authenticate(&self.gateway.endpoint, tcp, id).await
                };
                match timeout(Duration::from_secs(2), attempt)
                    .await
                    .map_err(io::Error::from)
                    .and_then(|r| r)
                {
                    Ok(tls) => break tls,
                    Err(error) => on_rejected(&error),
                }
            };
            exchange(&mut tls).await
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
    timeout(BUDGET, operation).await.map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "the commissioned gateway did not answer in time",
        )
    })?
}
