//! `smgw_wan::gwa`, the administrator's side of the exchange, against a scripted gateway.
use smgw_core::wakeup::{SignatureWidth, parse};
use smgw_wan::{
    FIXTURE_RECIPIENT, ProfileWindow,
    gwa::{CallbackListener, CommissionedGateway},
    transport::{
        Answer, Incoming, TlsEndpoint, callback_id, connect_callback, load_endpoint,
        peer_fingerprint, read_order, send_order, write_answer,
    },
    trigger::{Refusal, Trigger, lab_profile},
};
use std::{fs, net::SocketAddr, time::Duration};
use tempfile::tempdir;
use tokio::time::timeout;
use tokio::{
    io::AsyncWriteExt,
    net::{TcpStream, UdpSocket},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn historic() -> Trigger {
    Trigger::historic(lab_profile(), ProfileWindow::new(1_735_689_600).unwrap())
}

/// The gateway: verify the wake-up's recipient, call back, read the order and answer.
async fn gateway(
    endpoint: &TlsEndpoint,
    wakeup: &UdpSocket,
    callback: SocketAddr,
    answer: Option<Answer>,
) -> Result<Trigger> {
    let mut packet = [0; 109];
    let (count, _) = wakeup.recv_from(&mut packet).await?;
    let parsed = parse(&packet[..count], SignatureWidth::Bits256)?;
    assert_eq!(parsed.recipient_id, &FIXTURE_RECIPIENT);
    let id = callback_id(&packet[..count]);
    let mut tls = connect_callback(endpoint, callback, id, Duration::from_secs(2)).await?;
    let Incoming::Order(order) = read_order(&mut tls).await? else {
        return Err("the administrator sent a malformed order".into());
    };
    if let Some(answer) = answer {
        write_answer(&mut tls, Some(&order), &answer).await?;
    }
    Ok(order)
}

#[tokio::test]
async fn an_order_reaches_its_gateway_and_only_a_framed_answer_counts() -> Result<()> {
    let tmp = tempdir()?;
    let pki = tmp.path().join("pki");
    xtask::generate(&pki)?;
    let bundle = pki.join("management/gwa");
    let device = load_endpoint(&pki.join("management/smgw"))?;
    let target = CommissionedGateway::load(&bundle, FIXTURE_RECIPIENT)?;
    let original = peer_fingerprint(&bundle)?;
    assert_eq!(target.peer_fingerprint(), original);

    // A pin provisioned on disk after loading leaves this order's trust decision alone.
    fs::copy(bundle.join("tls.chain.pem"), bundle.join("peer.chain.pem"))?;
    assert_ne!(peer_fingerprint(&bundle)?, original);
    assert_eq!(target.peer_fingerprint(), original);

    let wakeup = UdpSocket::bind("127.0.0.1:0").await?;
    let on_demand = Trigger::on_demand("taf7-1", "emt-1", 1_735_689_600)?;
    for (order, answer) in [
        (historic(), Some(Answer::Accepted)),
        (on_demand, Some(Answer::Accepted)),
        (
            historic(),
            Some(Answer::Refused(Refusal::meter_unavailable())),
        ),
        (historic(), None),
    ] {
        let exchange = target
            .bind("127.0.0.1:0".parse()?, wakeup.local_addr()?)
            .await?;
        let callback = exchange.local_addr()?;
        let (sent, received) = tokio::join!(
            exchange.exchange(
                1_735_689_600,
                |_| {},
                async |tls| send_order(tls, &order).await
            ),
            gateway(&device, &wakeup, callback, answer.clone())
        );
        assert_eq!(received?, order);
        match answer {
            Some(answer) => assert_eq!(sent?, answer),
            None => assert!(
                sent.is_err(),
                "EOF before an answer must leave the order pending"
            ),
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_shared_listener_isolates_cancelled_unconfirmed_and_foreign_callbacks() -> Result<()> {
    let tmp = tempdir()?;
    let (pki, other) = (tmp.path().join("pki"), tmp.path().join("other"));
    xtask::generate(&pki)?;
    xtask::generate(&other)?;
    let target = CommissionedGateway::load(&pki.join("management/gwa"), FIXTURE_RECIPIENT)?;
    let device = load_endpoint(&pki.join("management/smgw"))?;
    let foreign = load_endpoint(&other.join("management/smgw"))?;
    let listener = CallbackListener::bind("127.0.0.1:0".parse()?).await?;
    let address = listener.local_addr();
    let udp = UdpSocket::bind("127.0.0.1:0").await?;
    let destination = udp.local_addr()?;
    let order = historic();
    let mut packet = [0; 108];
    let old = {
        let mut cancelled = Box::pin(target.order(&listener, destination, 1_735_689_600, &order));
        tokio::select! {
            done = &mut cancelled => panic!("unexpected result: {done:?}"),
            datagram = udp.recv_from(&mut packet) => assert_eq!(datagram?.0, 108),
        }
        callback_id(&packet)
    };
    let budget = Duration::from_secs(2);
    let callbacks = async {
        let (size, _) = udp.recv_from(&mut packet).await?;
        let current = callback_id(&packet[..size]);
        assert_ne!(old, current);
        // The cancelled attempt's registration is gone; a stranger cannot claim this one.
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
        // Announcing one attempt and confirming another inside TLS gets no order.
        let mut tcp = TcpStream::connect(address).await?;
        tcp.write_all(&current).await?;
        let mut stale = device.connect_socket(tcp, "gwa.test", budget).await?;
        stale.write_all(&old).await?;
        assert!(timeout(budget, read_order(&mut stale)).await?.is_err());
        let mut valid = connect_callback(&device, address, current, budget).await?;
        let Incoming::Order(received) = read_order(&mut valid).await? else {
            return Err("malformed order".into());
        };
        write_answer(&mut valid, Some(&received), &Answer::Accepted).await?;
        Result::Ok(received)
    };
    let (answer, received) = timeout(Duration::from_secs(5), async {
        tokio::join!(
            target.order(&listener, destination, 1_735_689_601, &order),
            callbacks
        )
    })
    .await?;
    assert_eq!(answer?, Answer::Accepted);
    assert_eq!(received?, order);
    Ok(())
}
