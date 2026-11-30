//! Route simulator callbacks to the worker that sent the signed wake-up.
use smgw::management::{SecureStream, TlsEndpoint};
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

type Attempt = [u8; 32];
struct Pending {
    endpoint: Arc<TlsEndpoint>,
    connection: Mutex<Option<oneshot::Sender<SecureStream>>>,
}
type Armed = Arc<Mutex<HashMap<Attempt, Arc<Pending>>>>;
pub(super) struct Registration(Attempt, Armed);
impl Drop for Registration {
    fn drop(&mut self) {
        self.1.lock().unwrap().remove(&self.0);
    }
}

/// Accepts callbacks for multiple independently pinned reads on one loopback address.
pub struct CallbackListener {
    address: SocketAddr,
    armed: Armed,
    task: JoinHandle<()>,
}
impl CallbackListener {
    /// Bind a commissioned address once, before scheduling any reads.
    pub async fn bind(address: SocketAddr) -> io::Result<Self> {
        smgw_sec::transport::check_loopback(address)?;
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let armed = Armed::default();
        let entries = armed.clone();
        let task = tokio::spawn(async move {
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = peers.join_next(), if !peers.is_empty()=>{},
                    incoming=listener.accept(), if peers.len()<32=>{
                        let tcp=match incoming{
                            Ok((tcp,_))=>tcp,
                            Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,
                            Err(e)=>{eprintln!("GWA callback listener: {e}");tokio::time::sleep(Duration::from_millis(100)).await;continue;}
                        };
                        let entries=entries.clone();
                        peers.spawn(async move{let _=timeout(Duration::from_secs(2),route(tcp,entries)).await;});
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
    /// The bound callback address, including a port assigned at bind time.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }
    pub(super) fn arm(
        &self,
        id: Attempt,
        endpoint: Arc<TlsEndpoint>,
    ) -> io::Result<(Registration, oneshot::Receiver<SecureStream>)> {
        use std::collections::hash_map::Entry;
        let mut entries = self.armed.lock().unwrap();
        if entries.len() >= 64 {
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
pub(super) async fn authenticate(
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
