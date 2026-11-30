#![cfg_attr(not(feature = "openssl"), no_std)]
#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

/// An already commissioned Brainpool P-256 public key for verifying ECDSA/SHA-256.
///
/// Implementations must bind the key to the brainpoolP256r1 curve before use.
/// Hash the original message bytes once with SHA-256. Each signature component
/// is an unsigned 32-byte big-endian integer. Return `Ok(true)` only for a valid
/// signature under the bound key, `Ok(false)` for a mismatch, or an error if
/// the provider could not perform verification.
pub trait BrainpoolP256Verifier {
    type Error: core::error::Error + 'static;

    fn verify(&mut self, message: &[u8], r: &[u8; 32], s: &[u8; 32]) -> Result<bool, Self::Error>;
}

/// OpenSSL implementation of the Brainpool signature profile.
#[cfg(feature = "openssl")]
pub mod openssl;

/// Provisioned identities for OpenSSL TLS endpoints.
#[cfg(feature = "openssl")]
pub mod tls;

#[cfg(feature = "async-tls")]
pub mod transport;
