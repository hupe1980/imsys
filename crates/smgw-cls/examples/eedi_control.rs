//! Exchange a CLS.EEDI MQTT control through a private two-leg gateway.
#[path = "eedi/exchange.rs"]
mod exchange;
#[path = "support/gateway.rs"]
mod gateway;

use gateway::{Result, through_gateway};
use std::{env, net::Ipv4Addr, path::Path};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
};

fn setting(key: &str) -> Result<String> {
    env::var(key)
        .map_err(|_| format!("missing {key}. Run just eedi to start a private broker.").into())
}

async fn simulate(dir: &Path) -> Result<()> {
    let broker_port: u16 = setting("SMGW_EEDI_PORT")?.parse()?;
    if broker_port == 0 {
        return Err("SMGW_EEDI_PORT must be a nonzero IPv4 loopback port".into());
    }
    let device_password = setting("SMGW_EEDI_DEVICE_PASSWORD")?;
    let backend_password = setting("SMGW_EEDI_BACKEND_PASSWORD")?;
    // The MQTT library dials TCP and owns a synchronous polling runtime. Keep
    // both small stream adapters inside this process, alongside the TLS endpoints.
    let ingress = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let device_port = ingress.local_addr()?.port();
    let channel = through_gateway(
        dir,
        "eedi.test",
        async |mut tls| {
            let (mut mqtt, _) = ingress.accept().await?;
            copy_bidirectional(&mut mqtt, &mut tls).await?;
            Ok(())
        },
        async |mut tls| {
            let mut broker = TcpStream::connect((Ipv4Addr::LOCALHOST, broker_port)).await?;
            copy_bidirectional(&mut tls, &mut broker).await?;
            Ok(())
        },
    );
    let clients = async {
        tokio::task::spawn_blocking(move || {
            exchange::run(device_port, broker_port, device_password, backend_password)
        })
        .await?
    };
    let (_, receipt) = tokio::try_join!(channel, clients)?;
    println!(
        "4200 W accepted for 60 s. Duplicate acknowledged. {} equipment dispatch. Readback: {} W with {} s remaining.",
        receipt.dispatches, receipt.watts, receipt.remaining_seconds
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    if let Some(dir) = gateway::pki_directory(
        "eedi_control",
        "Run a CLS.EEDI MQTT control and readback through the gateway. Use just eedi to provision the broker.",
    )? {
        simulate(&dir).await?;
    }
    Ok(())
}
