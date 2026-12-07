//! Both ends of INFO-REPORT content (TR-03109-1 v2.0 §3.4.4.3, §4.2.9).
//!
//! The gateway signs an export with its signature key (CMS SignedData) and
//! encrypts the result for the EMT's encryption certificate (CMS EnvelopedData).
//! The EMT checks who handed it over, decrypts, checks whose signature it
//! carries, and only then reads values. The administrator never holds the
//! EMT's key, so a delivery relayed through it (`viaGwa`) stays sealed.
//!
//! [`open`] does no I/O and stores nothing: the caller supplies the TLS peer it
//! saw, the commissioned gateways and a decryption provider, and keeps the
//! [`Delivery`] or acts on the [`Refused`] reason.

use crate::MAX_SEALED;
use crate::export::{self, Export};
use openssl::cms::{CMSOptions, CmsContentInfo};
use openssl::pkey::{PKeyRef, Private};
use openssl::stack::Stack;
use openssl::symm::Cipher;
use openssl::x509::{X509, X509Ref, store::X509StoreBuilder};
use std::{fmt, io};

/// A gateway the EMT expects deliveries from, as commissioned with it.
#[derive(Clone)]
pub struct Gateway {
    pub recipient: [u8; 9],
    /// The gateway's WAN TLS client leaf.
    pub tls: X509,
    /// The gateway's content signature certificate.
    pub signer: X509,
}

/// Who presented the delivery over TLS.
#[derive(Clone, Copy)]
pub enum Peer<'a> {
    /// The gateway itself, over INFO-REPORT.
    Gateway(&'a X509Ref),
    /// An administrator relaying for a gateway (`viaGwa`).
    Relay(&'a X509Ref),
}

/// The EMT's decryption key. A provider can keep it in a hardware module and
/// receive only the DER EnvelopedData.
pub trait Decrypt {
    fn decrypt(&self, enveloped_der: &[u8]) -> io::Result<Vec<u8>>;
}

/// A decryption key held in memory, with its certificate.
pub struct SoftwareKey<'a> {
    pub cert: &'a X509,
    pub key: &'a PKeyRef<Private>,
}

impl Decrypt for SoftwareKey<'_> {
    fn decrypt(&self, enveloped_der: &[u8]) -> io::Result<Vec<u8>> {
        Ok(CmsContentInfo::from_der(enveloped_der)?.decrypt(self.key, self.cert)?)
    }
}

/// How the delivery reached the EMT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Direct,
    Relayed,
}

/// An opened delivery: exact values, signed by a commissioned gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub gateway: [u8; 9],
    pub route: Route,
    /// SHA-256 of the signed export. Every sealing uses a fresh content key, so a
    /// re-delivery of the same values differs in its sealed bytes but not here:
    /// the receiving store keys deduplication on this.
    pub digest: [u8; 32],
    pub export: Export,
}

/// Why a delivery was refused. None of them carries peer-supplied content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    /// The TLS peer is neither a commissioned gateway nor a trusted relay.
    UnknownPeer,
    /// The content is not encrypted for this EMT, or not CMS at all.
    NotForUs,
    /// No commissioned gateway's signature verifies.
    BadSignature,
    /// The signer is not the gateway that presented it, or the content names another gateway.
    PeerMismatch,
    /// The signed content is not a valid export.
    Malformed,
}

impl Refused {
    pub fn code(self) -> &'static str {
        match self {
            Refused::TooLarge => "too_large",
            Refused::UnknownPeer => "unknown_peer",
            Refused::NotForUs => "not_for_us",
            Refused::BadSignature => "bad_signature",
            Refused::PeerMismatch => "peer_mismatch",
            Refused::Malformed => "malformed",
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Gateway: sign an export and encrypt it for the EMT.
pub fn seal(
    export: &Export,
    signer: &X509Ref,
    key: &PKeyRef<Private>,
    emt: &X509Ref,
) -> io::Result<Vec<u8>> {
    let content = export::encode(export)?;
    let signed = CmsContentInfo::sign(
        Some(signer),
        Some(key),
        None,
        Some(content.as_bytes()),
        CMSOptions::BINARY,
    )?
    .to_der()?;
    let mut recipients = Stack::new()?;
    recipients.push(emt.to_owned())?;
    let sealed = CmsContentInfo::encrypt(
        &recipients,
        &signed,
        Cipher::aes_256_cbc(),
        CMSOptions::BINARY,
    )?
    .to_der()?;
    if sealed.len() > MAX_SEALED {
        return Err(crate::invalid("sealed delivery exceeds its bound"));
    }
    Ok(sealed)
}

fn same(a: &X509Ref, b: &X509Ref) -> bool {
    matches!((a.to_der(), b.to_der()), (Ok(a), Ok(b)) if a == b)
}

/// EMT: open a sealed delivery.
pub fn open(
    peer: Peer<'_>,
    sealed: &[u8],
    gateways: &[Gateway],
    relays: &[X509],
    key: &impl Decrypt,
) -> Result<Delivery, Refused> {
    if sealed.len() > MAX_SEALED {
        return Err(Refused::TooLarge);
    }
    let presenter = match peer {
        Peer::Gateway(leaf) => Some(
            gateways
                .iter()
                .find(|g| same(&g.tls, leaf))
                .ok_or(Refused::UnknownPeer)?,
        ),
        Peer::Relay(leaf) => {
            if !relays.iter().any(|r| same(r, leaf)) {
                return Err(Refused::UnknownPeer);
            }
            None
        }
    };
    let signed = key.decrypt(sealed).map_err(|_| Refused::NotForUs)?;
    let mut signed = CmsContentInfo::from_der(&signed).map_err(|_| Refused::BadSignature)?;
    let (signer, content) = gateways
        .iter()
        .find_map(|g| verify(&mut signed, &g.signer).map(|content| (g, content)))
        .ok_or(Refused::BadSignature)?;
    if presenter.is_some_and(|p| p.recipient != signer.recipient) {
        return Err(Refused::PeerMismatch);
    }
    let export = export::decode(&content).map_err(|_| Refused::Malformed)?;
    if export.gateway != signer.recipient {
        return Err(Refused::PeerMismatch);
    }
    Ok(Delivery {
        gateway: signer.recipient,
        route: if presenter.is_some() {
            Route::Direct
        } else {
            Route::Relayed
        },
        digest: openssl::sha::sha256(&content),
        export,
    })
}

/// Verify against exactly one commissioned signer certificate. Its chain was
/// checked at commissioning, so only the pinned certificate is accepted here.
fn verify(signed: &mut CmsContentInfo, signer: &X509Ref) -> Option<Vec<u8>> {
    let mut certs = Stack::new().ok()?;
    certs.push(signer.to_owned()).ok()?;
    let store = X509StoreBuilder::new().ok()?.build();
    let mut out = Vec::new();
    signed
        .verify(
            Some(&certs),
            Some(&store),
            None,
            Some(&mut out),
            CMSOptions::NOINTERN | CMSOptions::NO_SIGNER_CERT_VERIFY | CMSOptions::BINARY,
        )
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FIXTURE_RECIPIENT, ProfileWindow, Record};
    use openssl::asn1::Asn1Time;
    use openssl::bn::{BigNum, MsbOption};
    use openssl::ec::{EcGroup, EcKey};
    use openssl::hash::MessageDigest;
    use openssl::nid::Nid;
    use openssl::pkey::PKey;
    use openssl::x509::X509NameBuilder;
    use openssl::x509::extension::KeyUsage;

    fn identity(name: &str, agreement: bool) -> (X509, PKey<Private>) {
        let group = EcGroup::from_curve_name(Nid::BRAINPOOL_P256R1).unwrap();
        let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let mut subject = X509NameBuilder::new().unwrap();
        subject.append_entry_by_nid(Nid::COMMONNAME, name).unwrap();
        let subject = subject.build();
        let mut cert = X509::builder().unwrap();
        cert.set_version(2).unwrap();
        let mut serial = BigNum::new().unwrap();
        serial.rand(64, MsbOption::ONE, false).unwrap();
        cert.set_serial_number(&serial.to_asn1_integer().unwrap())
            .unwrap();
        cert.set_subject_name(&subject).unwrap();
        cert.set_issuer_name(&subject).unwrap();
        cert.set_pubkey(&key).unwrap();
        cert.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        let mut usage = KeyUsage::new();
        if agreement {
            usage.key_agreement();
        } else {
            usage.digital_signature();
        }
        cert.append_extension(usage.critical().build().unwrap())
            .unwrap();
        cert.sign(&key, MessageDigest::sha256()).unwrap();
        (cert.build(), key)
    }

    struct Lab {
        a: Gateway,
        a_key: PKey<Private>,
        b: Gateway,
        b_key: PKey<Private>,
        emt: (X509, PKey<Private>),
        other_emt: (X509, PKey<Private>),
        relay: X509,
    }

    fn gateway(recipient: [u8; 9], name: &str) -> (Gateway, PKey<Private>) {
        let (tls, _) = identity(&format!("{name} tls"), false);
        let (signer, key) = identity(&format!("{name} sig"), false);
        (
            Gateway {
                recipient,
                tls,
                signer,
            },
            key,
        )
    }

    fn lab() -> Lab {
        let (a, a_key) = gateway(FIXTURE_RECIPIENT, "a");
        let mut b_id = FIXTURE_RECIPIENT;
        b_id[8] = 2;
        let (b, b_key) = gateway(b_id, "b");
        let enc = || identity("emt enc", true);
        Lab {
            a,
            a_key,
            b,
            b_key,
            emt: enc(),
            other_emt: enc(),
            relay: identity("gwa", false).0,
        }
    }

    fn export(gateway: [u8; 9]) -> Export {
        Export {
            gateway,
            window: ProfileWindow::new(900).unwrap(),
            records: vec![Record {
                reference_utc: 900,
                measured_utc: 901,
                coefficient: 123_456_789_012_345_678_901_234_567_890,
                scale: -4,
                meter_status: None,
            }],
        }
    }

    fn open_as(lab: &Lab, peer: Peer<'_>, sealed: &[u8]) -> Result<Delivery, Refused> {
        let key = SoftwareKey {
            cert: &lab.emt.0,
            key: &lab.emt.1,
        };
        open(
            peer,
            sealed,
            &[lab.a.clone(), lab.b.clone()],
            std::slice::from_ref(&lab.relay),
            &key,
        )
    }

    #[test]
    fn a_sealed_export_opens_with_exact_values_directly_and_relayed() {
        let lab = lab();
        let sealed = seal(
            &export(lab.a.recipient),
            &lab.a.signer,
            &lab.a_key,
            &lab.emt.0,
        )
        .unwrap();
        let direct = open_as(&lab, Peer::Gateway(&lab.a.tls), &sealed).unwrap();
        assert_eq!(direct.export, export(lab.a.recipient));
        assert_eq!(
            (direct.gateway, direct.route),
            (lab.a.recipient, Route::Direct)
        );
        let resealed = seal(
            &export(lab.a.recipient),
            &lab.a.signer,
            &lab.a_key,
            &lab.emt.0,
        )
        .unwrap();
        assert_ne!(resealed, sealed);
        let again = open_as(&lab, Peer::Gateway(&lab.a.tls), &resealed).unwrap();
        assert_eq!(
            again.digest, direct.digest,
            "a re-delivery is recognised by its content"
        );
        let encoded = crate::export::encode(&direct.export).unwrap();
        assert_eq!(direct.digest, openssl::sha::sha256(encoded.as_bytes()));
        let relayed = open_as(&lab, Peer::Relay(&lab.relay), &sealed).unwrap();
        assert_eq!(relayed.route, Route::Relayed);
        assert_eq!(relayed.export, direct.export);
    }

    #[test]
    fn foreign_tampered_and_misattributed_deliveries_are_refused() {
        let lab = lab();
        let by_a = seal(
            &export(lab.a.recipient),
            &lab.a.signer,
            &lab.a_key,
            &lab.emt.0,
        )
        .unwrap();
        let by_b = seal(
            &export(lab.b.recipient),
            &lab.b.signer,
            &lab.b_key,
            &lab.emt.0,
        )
        .unwrap();
        // B's delivery over A's TLS.
        assert_eq!(
            open_as(&lab, Peer::Gateway(&lab.a.tls), &by_b),
            Err(Refused::PeerMismatch)
        );
        // A signs content that claims to be B's.
        let claims_b = seal(
            &export(lab.b.recipient),
            &lab.a.signer,
            &lab.a_key,
            &lab.emt.0,
        )
        .unwrap();
        assert_eq!(
            open_as(&lab, Peer::Relay(&lab.relay), &claims_b),
            Err(Refused::PeerMismatch)
        );
        // A stranger's TLS leaf, or the relay's leaf presented as a gateway.
        let stranger = identity("x", false).0;
        assert_eq!(
            open_as(&lab, Peer::Gateway(&stranger), &by_a),
            Err(Refused::UnknownPeer)
        );
        assert_eq!(
            open_as(&lab, Peer::Relay(&lab.a.tls), &by_a),
            Err(Refused::UnknownPeer)
        );
        // Encrypted for another EMT.
        let elsewhere = seal(
            &export(lab.a.recipient),
            &lab.a.signer,
            &lab.a_key,
            &lab.other_emt.0,
        )
        .unwrap();
        assert_eq!(
            open_as(&lab, Peer::Gateway(&lab.a.tls), &elsewhere),
            Err(Refused::NotForUs)
        );
        // Signed by a key nobody commissioned.
        let (rogue_cert, rogue_key) = identity("rogue", false);
        let rogue = seal(
            &export(lab.a.recipient),
            &rogue_cert,
            &rogue_key,
            &lab.emt.0,
        )
        .unwrap();
        assert_eq!(
            open_as(&lab, Peer::Gateway(&lab.a.tls), &rogue),
            Err(Refused::BadSignature)
        );
        // Encrypted for the EMT but never signed.
        let mut emt = Stack::new().unwrap();
        emt.push(lab.emt.0.clone()).unwrap();
        let content = crate::export::encode(&export(lab.a.recipient)).unwrap();
        let unsigned = CmsContentInfo::encrypt(
            &emt,
            content.as_bytes(),
            Cipher::aes_256_cbc(),
            CMSOptions::BINARY,
        )
        .unwrap()
        .to_der()
        .unwrap();
        assert_eq!(
            open_as(&lab, Peer::Gateway(&lab.a.tls), &unsigned),
            Err(Refused::BadSignature)
        );
        // Any changed byte.
        for i in [10, by_a.len() / 2, by_a.len() - 1] {
            let mut tampered = by_a.clone();
            tampered[i] ^= 1;
            assert!(
                open_as(&lab, Peer::Gateway(&lab.a.tls), &tampered).is_err(),
                "byte {i}"
            );
        }
        assert_eq!(
            open_as(&lab, Peer::Gateway(&lab.a.tls), &vec![0; MAX_SEALED + 1]),
            Err(Refused::TooLarge)
        );
    }
}
