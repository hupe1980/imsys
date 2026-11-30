//! Run one application exchange through the simulator's authenticated loopback route.
use smgw_cls::transport::{SmgwProxy, TlsEndpoint};
use std::{
    net::Ipv4Addr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_openssl::SslStream;

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const HANDSHAKE: Duration = Duration::from_secs(5);
pub(crate) const SESSION: Duration = Duration::from_secs(15);
pub(crate) type Stream = SslStream<TcpStream>;

pub(crate) async fn through_gateway<T>(
    dir: &Path,
    route: &str,
    local: impl AsyncFnOnce(Stream) -> Result<()>,
    remote: impl AsyncFnOnce(Stream) -> Result<T>,
) -> Result<T> {
    let gateway = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let emt = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let cls = TlsEndpoint::load(dir, "han", "cls", "smgw")?;
    let aemt = TlsEndpoint::load(dir, "wan", "aemt", "smgw")?;
    let mut proxy = SmgwProxy::new(
        TlsEndpoint::load(dir, "han", "smgw", "cls")?,
        TlsEndpoint::load(dir, "wan", "smgw", "aemt")?,
        route.into(),
        emt.local_addr()?,
        "aemt.test".into(),
        HANDSHAKE,
        SESSION,
    )?;
    let gateway_addr = gateway.local_addr()?;
    let provider = async {
        let stream = cls.connect(gateway_addr, route, HANDSHAKE).await?;
        local(stream).await
    };
    let relay = async {
        let (stream, _) = gateway.accept().await?;
        proxy.relay(stream).await?;
        Result::Ok(())
    };
    let reader = async {
        let (socket, _) = emt.accept().await?;
        remote(aemt.accept(socket, HANDSHAKE).await?).await
    };
    let (_, _, result) =
        timeout(SESSION, async { tokio::try_join!(provider, relay, reader) }).await??;
    Ok(result)
}

pub(crate) fn pki_directory(name: &str, description: &str) -> Result<Option<PathBuf>> {
    let mut args = std::env::args_os().skip(1);
    let dir = args.next().unwrap_or_else(|| "target/test-pki".into());
    if args.next().is_some() {
        return Err(format!("usage: {name} [PKI_DIRECTORY]").into());
    }
    if dir == "--help" || dir == "-h" {
        println!(
            "{description}\n\nUsage: {name} [PKI_DIRECTORY]\nDefault: target/test-pki\nGenerate fixtures: cargo run -p xtask -- gen-pki"
        );
        return Ok(None);
    }
    let dir = PathBuf::from(dir);
    if !dir.is_dir() {
        return Err(format!("PKI directory {} is missing. Generate it with cargo run -p xtask -- gen-pki <DIRECTORY>.", dir.display()).into());
    }
    Ok(Some(dir))
}
