//! The lab's metering data system in the EMT role: it receives the deliveries a
//! gateway sends over INFO-REPORT, opens them with `smgw-wan::emt` and keeps the
//! values. It stands in for another member's product; nothing in `gwad` links it.
#![forbid(unsafe_code)]
mod ui;

use openssl::pkey::PKey;
use smgw_wan::{
    FIXTURE_RECIPIENT,
    emt::{self, Gateway, Peer, Refused, SoftwareKey},
    format_recipient, parse_recipient,
    transport::{
        TlsEndpoint, answer_sealed, load_endpoint, read_info_report, read_leaf,
        read_provisioned_pem,
    },
};
use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    net::SocketAddr,
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HELP: &str =
    "Usage: emt-sim serve DELIVERY_BUNDLE LISTEN_TCP [RECIPIENT_HEX] [--ui LOOPBACK:PORT]

Receive the readings a commissioned gateway delivers, as the external market participant
(EMT) its processing profile names. DELIVERY_BUNDLE is the delivery/emt directory generated
by xtask gen-pki: the EMT's TLS identity, its decryption key, and the gateway's TLS and
signature certificates. LISTEN_TCP is a literal loopback address; port 0 picks one.
RECIPIENT_HEX defaults to 0e5453540000000001. Stop the simulator with Ctrl-C.";
const IO_TIMEOUT: Duration = Duration::from_secs(2);

fn loopback(address: &OsStr) -> Result<SocketAddr> {
    let address: SocketAddr = address
        .to_str()
        .ok_or("socket address must be ASCII")?
        .parse()?;
    if !address.ip().is_loopback() {
        return Err("expected a literal loopback socket address".into());
    }
    Ok(address)
}

/// What the EMT was commissioned with: its identity and the one gateway it serves.
struct Commissioning {
    endpoint: TlsEndpoint,
    gateway: Gateway,
    cert: openssl::x509::X509,
    key: PKey<openssl::pkey::Private>,
}

impl Commissioning {
    fn load(bundle: &Path, recipient: [u8; 9]) -> Result<Self> {
        Ok(Self {
            endpoint: load_endpoint(bundle)?,
            gateway: Gateway {
                recipient,
                tls: read_leaf(bundle.join("peer.chain.pem"))?,
                signer: read_leaf(bundle.join("gateway.sig.pem"))?,
            },
            cert: read_leaf(bundle.join("enc.pem"))?,
            key: PKey::private_key_from_pem(&read_provisioned_pem(bundle.join("enc.key.pem"))?)?,
        })
    }

    /// Authenticate the peer, read one delivery, open it and answer.
    async fn receive(&self, tcp: tokio::net::TcpStream, store: &ui::Shared) -> io::Result<()> {
        let mut tls = self.endpoint.accept(tcp, IO_TIMEOUT).await?;
        let sealed = timeout(IO_TIMEOUT, read_info_report(&mut tls)).await??;
        let leaf = tls
            .ssl()
            .peer_certificate()
            .ok_or_else(|| io::Error::other("the peer presented no certificate"))?;
        let key = SoftwareKey {
            cert: &self.cert,
            key: &self.key,
        };
        let opened = emt::open(
            Peer::Gateway(&leaf),
            &sealed,
            std::slice::from_ref(&self.gateway),
            &[],
            &key,
        );
        let status = match opened {
            Ok(delivery) => {
                let new = store.lock().unwrap().receive(&delivery);
                let mut out = io::stdout().lock();
                writeln!(
                    out,
                    "RECEIVED gateway={} window={} records={} duplicate={}",
                    format_recipient(&delivery.gateway),
                    delivery.export.window.first(),
                    delivery.export.records.len(),
                    !new
                )?;
                for r in &delivery.export.records {
                    let status = r
                        .meter_status
                        .map_or_else(|| "none".into(), |n| n.to_string());
                    writeln!(
                        out,
                        "RECORD reference_utc={} measured_utc={} coefficient={} scale={} status={status}",
                        r.reference_utc, r.measured_utc, r.coefficient, r.scale
                    )?;
                }
                out.flush()?;
                204
            }
            Err(refused) => {
                store.lock().unwrap().refuse(refused);
                eprintln!("emt-sim: delivery refused: {refused}");
                match refused {
                    Refused::TooLarge => 413,
                    Refused::Malformed => 400,
                    _ => 403,
                }
            }
        };
        timeout(IO_TIMEOUT, answer_sealed(&mut tls, status)).await?
    }
}

async fn serve(
    bundle: &Path,
    listen: SocketAddr,
    recipient: [u8; 9],
    console: Option<SocketAddr>,
) -> Result<()> {
    let commissioning = Arc::new(Commissioning::load(bundle, recipient)?);
    let listener = TcpListener::bind(listen).await?;
    let store = ui::Store::new(recipient, listener.local_addr()?);
    if let Some(address) = console {
        sim_console::Console::bind(
            address,
            sim_console::Page {
                role: "emt",
                script: include_str!("../web/emt.js"),
            },
        )?
        .spawn(ui::routes(store.clone()))?;
    }
    println!("READY emt-sim tcp={}", listener.local_addr()?);
    io::stdout().flush()?;
    loop {
        let (tcp, _) = listener.accept().await?;
        // One delivery at a time keeps memory bounded; a gateway retries later.
        if let Err(error) = commissioning.receive(tcp, &store).await {
            eprintln!("emt-sim: session failed: {error}");
        }
    }
}

async fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if matches!(args.last().and_then(|a| a.to_str()), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let [command, bundle, listen, tail @ ..] = args.as_slice() else {
        return Err(HELP.into());
    };
    if command != "serve" {
        return Err(HELP.into());
    }
    let (mut recipient, mut console) = (None, None);
    let mut rest = tail.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--ui") => console = Some(loopback(rest.next().ok_or(HELP)?)?),
            Some(hex) if recipient.is_none() && !hex.starts_with("--") => {
                recipient = Some(parse_recipient(hex)?);
            }
            _ => return Err(HELP.into()),
        }
    }
    serve(
        Path::new(bundle),
        loopback(listen)?,
        recipient.unwrap_or(FIXTURE_RECIPIENT),
        console,
    )
    .await
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("emt-sim: {error}");
            ExitCode::FAILURE
        }
    }
}
