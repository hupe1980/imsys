mod signing;
pub use signing::BrainpoolP256SigningKey;

use crate::BrainpoolP256Verifier;
use ::openssl::{
    bn::BigNum,
    ecdsa::EcdsaSig,
    error::ErrorStack,
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Public},
    sign::Verifier,
};
use core::fmt;

/// Configuration failure while loading a provisioned verifier key.
#[derive(Debug)]
pub enum PublicKeyError {
    /// The key is not a valid named brainpoolP256r1 public key.
    InvalidKey,
    /// OpenSSL could not decode the supplied SubjectPublicKeyInfo.
    Decode(ErrorStack),
}

impl fmt::Display for PublicKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey => f.write_str("expected a valid Brainpool P-256 public key"),
            Self::Decode(error) => error.fmt(f),
        }
    }
}

impl core::error::Error for PublicKeyError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::InvalidKey => None,
            Self::Decode(error) => Some(error),
        }
    }
}

/// A provisioned OpenSSL public key checked for the Brainpool P-256 signature profile.
#[derive(Clone)]
pub struct BrainpoolP256PublicKey(PKey<Public>);

impl BrainpoolP256PublicKey {
    /// Load the SubjectPublicKeyInfo from an independently trusted PEM.
    pub fn from_pem(pem: &[u8]) -> Result<Self, PublicKeyError> {
        Self::new(PKey::public_key_from_pem(pem).map_err(PublicKeyError::Decode)?)
    }

    /// Bind a public key obtained from an authenticated source, for example a validated certificate.
    pub fn new(key: PKey<Public>) -> Result<Self, PublicKeyError> {
        let ec = key.ec_key().map_err(|_| PublicKeyError::InvalidKey)?;
        if ec.group().curve_name() != Some(Nid::BRAINPOOL_P256R1) {
            return Err(PublicKeyError::InvalidKey);
        }
        ec.check_key().map_err(|_| PublicKeyError::InvalidKey)?;
        Ok(Self(key))
    }
}

impl BrainpoolP256Verifier for BrainpoolP256PublicKey {
    type Error = ErrorStack;

    fn verify(&mut self, message: &[u8], r: &[u8; 32], s: &[u8; 32]) -> Result<bool, Self::Error> {
        // EVP accepts a DER-encoded ECDSA signature.
        let signature =
            EcdsaSig::from_private_components(BigNum::from_slice(r)?, BigNum::from_slice(s)?)?;
        Verifier::new(MessageDigest::sha256(), &self.0)?
            .verify_oneshot(&signature.to_der()?, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::openssl::ec::{EcGroup, EcKey};

    #[test]
    fn commissioning_requires_a_well_formed_brainpool_public_key() {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let other = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        assert!(matches!(
            BrainpoolP256PublicKey::from_pem(&other.public_key_to_pem().unwrap()),
            Err(PublicKeyError::InvalidKey)
        ));
        assert!(matches!(
            BrainpoolP256PublicKey::from_pem(b""),
            Err(PublicKeyError::Decode(_))
        ));
    }
}
