//! Provision a certificate chain and its OpenSSL signing key for a TLS endpoint.

use ::openssl::{
    error::ErrorStack,
    pkey::{PKey, Private},
    ssl::{SslContextBuilder, SslMethod},
    x509::X509,
};
use std::io;

/// A leaf certificate, its intermediates in issuer order, and a matching signing
/// key. The key can be a provider handle whose private material stays on a token.
pub struct TlsIdentity {
    leaf: X509,
    intermediates: Vec<X509>,
    key: PKey<Private>,
}

impl TlsIdentity {
    /// Bind an already provisioned signing key using its public component.
    /// The leaf is presented first and the root belongs in the peer's trust store.
    pub fn new(leaf: X509, intermediates: Vec<X509>, key: PKey<Private>) -> io::Result<Self> {
        if !leaf.public_key()?.public_eq(&key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "TLS certificate and signing key do not match",
            ));
        }
        Ok(Self {
            leaf,
            intermediates,
            key,
        })
    }

    /// Read a leaf-first PEM certificate chain and an unencrypted PEM key or
    /// provider key reference. To use a PKCS#11 reference PEM, configure the
    /// OpenSSL provider and token login before constructing the identity.
    /// An already unlocked key handle can be supplied directly to [`Self::new`].
    pub fn from_pem(chain: &[u8], key: &[u8]) -> io::Result<Self> {
        let mut chain = X509::stack_from_pem(chain)?.into_iter();
        let leaf = chain.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "empty TLS certificate chain")
        })?;
        // Endpoint provisioning is noninteractive. The deployment supplies any
        // token login through its provider configuration.
        let key = PKey::private_key_from_pem_callback(key, |_| Ok(0)).map_err(|_| {
            // Provider errors can include the configured locator or PIN source.
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "unable to load TLS signing key",
            )
        })?;
        Self::new(leaf, chain.collect(), key)
    }

    /// Start a fresh OpenSSL context with this local identity. The transport
    /// configures its TLS profile, trust anchors and peer authentication on it.
    pub fn into_context_builder(self, method: SslMethod) -> Result<SslContextBuilder, ErrorStack> {
        let mut context = SslContextBuilder::new(method)?;
        context.set_certificate(&self.leaf)?;
        for intermediate in self.intermediates {
            context.add_extra_chain_cert(intermediate)?;
        }
        context.set_private_key(&self.key)?;
        context.check_private_key()?;
        Ok(context)
    }
}
