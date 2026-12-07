//! INFO-REPORT over the generated credentials: the gateway signs and encrypts an
//! export, posts it over pinned mutual TLS, and only the EMT can open it.
use openssl::pkey::PKey;
use smgw_wan::{
    FIXTURE_RECIPIENT, ProfileWindow, Record,
    emt::{self, Gateway, Peer, Refused, SoftwareKey},
    export::Export,
    transport::{answer_sealed, load_endpoint, post_info_report, read_info_report, read_leaf},
};
use std::{fs, time::Duration};
use tempfile::tempdir;
use tokio::net::TcpListener;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn a_gateway_delivery_opens_only_at_its_commissioned_emt() -> Result<()> {
    let tmp = tempdir()?;
    let pki = tmp.path().join("pki");
    xtask::generate(&pki)?;
    let (gateway_dir, emt_dir) = (pki.join("delivery/smgw"), pki.join("delivery/emt"));
    let export = Export {
        gateway: FIXTURE_RECIPIENT,
        window: ProfileWindow::new(900)?,
        records: vec![Record {
            reference_utc: 900,
            measured_utc: 902,
            coefficient: -170_141_183_460_469_231_731_687_303_715_884_105_728,
            scale: -128,
            meter_status: Some(u32::MAX),
        }],
    };
    let signer = read_leaf(gateway_dir.join("sig.pem"))?;
    let signing_key = PKey::private_key_from_pem(&fs::read(gateway_dir.join("sig.key.pem"))?)?;
    let emt_cert = read_leaf(gateway_dir.join("emt.enc.pem"))?;
    let sealed = emt::seal(&export, &signer, &signing_key, &emt_cert)?;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let budget = Duration::from_secs(3);
    let (gateway, receiver) = (load_endpoint(&gateway_dir)?, load_endpoint(&emt_dir)?);
    let (status, (received, leaf)) = tokio::try_join!(
        async {
            let mut tls = gateway.connect(address, "emt.test", budget).await?;
            Result::Ok(post_info_report(&mut tls, &sealed).await?)
        },
        async {
            let mut tls = receiver.accept(listener.accept().await?.0, budget).await?;
            let body = read_info_report(&mut tls).await?;
            let leaf = tls.ssl().peer_certificate().ok_or("no peer certificate")?;
            answer_sealed(&mut tls, 204).await?;
            Result::Ok((body, leaf))
        }
    )?;
    assert_eq!(status, 204);
    assert_eq!(received, sealed);

    let commissioned = [Gateway {
        recipient: FIXTURE_RECIPIENT,
        tls: read_leaf(emt_dir.join("peer.chain.pem"))?,
        signer: read_leaf(emt_dir.join("gateway.sig.pem"))?,
    }];
    let (cert, key) = (
        read_leaf(emt_dir.join("enc.pem"))?,
        PKey::private_key_from_pem(&fs::read(emt_dir.join("enc.key.pem"))?)?,
    );
    let delivery = emt::open(
        Peer::Gateway(&leaf),
        &received,
        &commissioned,
        &[],
        &SoftwareKey {
            cert: &cert,
            key: &key,
        },
    )
    .map_err(|r| r.to_string())?;
    assert_eq!(delivery.export, export);

    // No key the administrator holds opens it, and the administrator's TLS leaf
    // is not a commissioned gateway.
    let gwa = pki.join("management/gwa");
    let (admin_cert, admin_key) = (
        read_leaf(gwa.join("tls.chain.pem"))?,
        PKey::private_key_from_pem(&fs::read(gwa.join("tls.key.pem"))?)?,
    );
    let admin = SoftwareKey {
        cert: &admin_cert,
        key: &admin_key,
    };
    assert_eq!(
        emt::open(Peer::Gateway(&leaf), &received, &commissioned, &[], &admin),
        Err(Refused::NotForUs)
    );
    let admin_leaf = read_leaf(gwa.join("tls.chain.pem"))?;
    assert_eq!(
        emt::open(
            Peer::Gateway(&admin_leaf),
            &received,
            &commissioned,
            &[],
            &SoftwareKey {
                cert: &cert,
                key: &key
            }
        ),
        Err(Refused::UnknownPeer)
    );
    Ok(())
}
