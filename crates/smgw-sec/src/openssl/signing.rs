use super::BrainpoolP256PublicKey;
use ::openssl::{
    ecdsa::EcdsaSig,
    error::ErrorStack,
    hash::MessageDigest,
    pkey::{PKey, Private},
    sign::Signer,
};
use std::io;

/// A commissioned Brainpool P-256 signing key for ECDSA/SHA-256.
/// OpenSSL retains the original signing handle, including for provider keys.
pub struct BrainpoolP256SigningKey(PKey<Private>);

impl BrainpoolP256SigningKey {
    /// Validate the public component of an already provisioned signing handle.
    pub fn new(key: PKey<Private>) -> io::Result<Self> {
        let public = PKey::public_key_from_der(&key.public_key_to_der()?)?;
        BrainpoolP256PublicKey::new(public)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Ok(Self(key))
    }

    /// Load a software private key or configured provider reference without prompting.
    pub fn from_pem(pem: &[u8]) -> io::Result<Self> {
        let key = PKey::private_key_from_pem_callback(pem, |_| Ok(0)).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "unable to load signing key")
        })?;
        Self::new(key)
    }

    /// Sign the original message bytes. Return the two 32-byte plain ECDSA components
    /// in the big-endian representation used by wake-up management datagrams.
    pub fn sign(&self, message: &[u8]) -> Result<([u8; 32], [u8; 32]), ErrorStack> {
        let mut signer = Signer::new(MessageDigest::sha256(), &self.0)?;
        let signature = EcdsaSig::from_der(&signer.sign_oneshot_to_vec(message)?)?;
        let mut r = [0; 32];
        let mut s = [0; 32];
        r.copy_from_slice(&signature.r().to_vec_padded(32)?);
        s.copy_from_slice(&signature.s().to_vec_padded(32)?);
        Ok((r, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BrainpoolP256Verifier;
    use ::openssl::{
        ec::{EcGroup, EcKey},
        nid::Nid,
    };

    fn key(curve: Nid) -> PKey<Private> {
        PKey::from_ec_key(EcKey::generate(&EcGroup::from_curve_name(curve).unwrap()).unwrap())
            .unwrap()
    }

    #[test]
    fn binds_plain_signature_to_message_and_commissioned_curve() {
        let valid = key(Nid::BRAINPOOL_P256R1);
        let mut verifier =
            BrainpoolP256PublicKey::from_pem(&valid.public_key_to_pem().unwrap()).unwrap();
        let signing =
            BrainpoolP256SigningKey::from_pem(&valid.private_key_to_pem_pkcs8().unwrap()).unwrap();
        let (r, s) = signing.sign(b"wake-up").unwrap();
        assert!(verifier.verify(b"wake-up", &r, &s).unwrap());
        assert!(!verifier.verify(b"different", &r, &s).unwrap());
        assert!(matches!(
            BrainpoolP256SigningKey::new(key(Nid::X9_62_PRIME256V1)),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput
        ));
    }
}
