//! Check credential isolation and the direction of the management exchange.
use smgw::{
    management::{load_endpoint, read_request, request_profile, write_profile},
    taf15::Record,
};
use std::{fs, io, time::Duration};
use tempfile::tempdir;
use tokio::{net::TcpListener, time::timeout};

#[tokio::test]
async fn gateway_dials_and_serves_only_its_commissioned_administrator() -> xtask::Result<()> {
    let tmp = tempdir()?;
    let pki = tmp.path().join("pki");
    xtask::generate(&pki)?;
    let gateway_dir = pki.join("management/smgw");
    let gwa_dir = pki.join("management/gwa");
    let gateway = load_endpoint(&gateway_dir)?;
    let gwa = load_endpoint(&gwa_dir)?;
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    let budget = Duration::from_secs(3);
    let record = Record {
        reference_utc: 900,
        measured_utc: 902,
        coefficient: 12355,
        scale: -1,
        meter_status: Some(1),
    };
    timeout(budget, async {
        let ((), rows) = tokio::try_join!(
            async {
                let mut tls = gateway.connect(addr, "gwa.test", budget).await?;
                let window = read_request(&mut tls).await?;
                write_profile(&mut tls, window, &[record]).await
            },
            async {
                let mut tls = gwa.accept(socket.accept().await?.0, budget).await?;
                request_profile(&mut tls, Default::default()).await
            }
        )?;
        assert_eq!(rows, [record]);
        Ok::<_, io::Error>(())
    })
    .await??;

    // A real server certificate from another fixture has the right role/name,
    // but the gateway trusts only its own commissioned GWA.
    let foreign = tmp.path().join("foreign");
    xtask::generate(&foreign)?;
    let stranger = load_endpoint(&foreign.join("management/gwa"))?;
    let (client, _) = tokio::join!(gateway.connect(addr, "gwa.test", budget), async {
        stranger.accept(socket.accept().await?.0, budget).await
    });
    assert!(client.is_err());

    // Keep the right trust anchor but provision the wrong leaf pin.
    fs::copy(
        gateway_dir.join("tls.chain.pem"),
        gateway_dir.join("peer.chain.pem"),
    )?;
    let wrong_pin = load_endpoint(&gateway_dir)?;
    let (client, _) = tokio::join!(wrong_pin.connect(addr, "gwa.test", budget), async {
        gwa.accept(socket.accept().await?.0, budget).await
    });
    assert!(client.is_err());
    Ok(())
}

#[tokio::test]
async fn read_job_uses_its_loaded_pin_and_only_a_valid_response_reports_outage() -> xtask::Result<()>
{
    use gwa_core::{CommissionedGateway, FIXTURE_RECIPIENT, ReadOutcome, peer_fingerprint};
    use smgw::management::write_unavailable;
    use tokio::net::UdpSocket;

    let tmp = tempdir()?;
    let pki = tmp.path().join("pki");
    xtask::generate(&pki)?;
    let bundle = pki.join("management/gwa");
    let device = load_endpoint(&pki.join("management/smgw"))?;
    let target = CommissionedGateway::load(&bundle, FIXTURE_RECIPIENT)?;
    let original = peer_fingerprint(&bundle)?;
    assert_eq!(target.peer_fingerprint(), original);

    // Provision a different pin on disk after loading. This read keeps its
    // original trust decision. A new job execution would see the updated pin.
    fs::copy(bundle.join("tls.chain.pem"), bundle.join("peer.chain.pem"))?;
    assert_ne!(peer_fingerprint(&bundle)?, original);
    assert_eq!(target.peer_fingerprint(), original);
    let wakeup = UdpSocket::bind("127.0.0.1:0").await?;
    let budget = Duration::from_secs(4);
    for report_outage in [true, false] {
        let exchange = target
            .bind("127.0.0.1:0".parse()?, wakeup.local_addr()?)
            .await?;
        let address = exchange.local_addr()?;
        let device_reply = async {
            let mut packet = [0; 109];
            let (count, _) = wakeup.recv_from(&mut packet).await?;
            let parsed =
                smgw::wakeup::parse(&packet[..count], smgw::wakeup::SignatureWidth::Bits256)?;
            assert_eq!(parsed.recipient_id, &FIXTURE_RECIPIENT);
            assert_eq!(parsed.unix_seconds, 1735689600);
            let mut tls = smgw::management::connect_callback(
                &device,
                address,
                smgw::management::callback_id(&packet[..count]),
                budget,
            )
            .await?;
            let window = read_request(&mut tls).await?;
            if report_outage {
                write_unavailable(&mut tls, window).await?;
            }
            xtask::Result::Ok(())
        };
        let (read, reply) = timeout(budget, async {
            tokio::join!(
                exchange.read(1735689600, Default::default(), |_| {}),
                device_reply
            )
        })
        .await?;
        reply?;
        if report_outage {
            assert_eq!(read?, ReadOutcome::MeterUnavailable);
        } else {
            assert!(
                read.is_err(),
                "EOF during a response must leave the job pending"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn shared_listener_isolates_cancelled_and_unconfirmed_callbacks() -> xtask::Result<()> {
    use gwa_core::{CallbackListener, CommissionedGateway, ReadOutcome};
    use smgw::management::{FIXTURE_RECIPIENT, callback_id, connect_callback, write_unavailable};
    use tokio::{
        io::AsyncWriteExt,
        net::{TcpStream, UdpSocket},
    };
    let tmp = tempdir()?;
    let bundle = tmp.path().join("pki");
    let other = tmp.path().join("other");
    xtask::generate(&bundle)?;
    xtask::generate(&other)?;
    let target = CommissionedGateway::load(&bundle.join("management/gwa"), FIXTURE_RECIPIENT)?;
    let device = load_endpoint(&bundle.join("management/smgw"))?;
    let foreign = load_endpoint(&other.join("management/smgw"))?;
    let listener = CallbackListener::bind("127.0.0.1:0".parse()?).await?;
    let address = listener.local_addr();
    let udp = UdpSocket::bind("127.0.0.1:0").await?;
    let destination = udp.local_addr()?;
    let mut packet = [0; 108];
    let old = {
        let mut cancelled =
            Box::pin(target.read_shared(&listener, destination, 1735689600, Default::default()));
        tokio::select! {
            done= &mut cancelled=>panic!("unexpected result: {done:?}"),
            datagram=udp.recv_from(&mut packet)=>assert_eq!(datagram?.0,108)
        }
        callback_id(&packet)
    };
    let budget = Duration::from_secs(2);
    let callbacks = async {
        let (size, _) = udp.recv_from(&mut packet).await?;
        let current = callback_id(&packet[..size]);
        assert_ne!(old, current);
        assert!(
            connect_callback(&device, address, old, budget)
                .await
                .is_err()
        );
        assert!(
            connect_callback(&foreign, address, current, budget)
                .await
                .is_err()
        );
        let mut tcp = TcpStream::connect(address).await?;
        tcp.write_all(&current).await?;
        let mut stale = device.connect_socket(tcp, "gwa.test", budget).await?;
        stale.write_all(&old).await?;
        assert!(timeout(budget, read_request(&mut stale)).await?.is_err());
        let mut valid = connect_callback(&device, address, current, budget).await?;
        let window = read_request(&mut valid).await?;
        write_unavailable(&mut valid, window).await
    };
    let (result, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            target.read_shared(&listener, destination, 1735689601, Default::default()),
            callbacks
        )
    })
    .await??;
    assert_eq!(result, ReadOutcome::MeterUnavailable);
    Ok(())
}
