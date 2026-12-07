# smgw-sec

`smgw-sec` supplies the Brainpool P-256 signatures and TLS identities a smart meter gateway and its administrator use (BSI TR-03116-3). The default crate is dependency-free, requires no allocator and builds with `no_std`. Implement `BrainpoolP256Verifier` for a commissioned verification key to supply ECDSA/SHA-256 verification to the gateway wake-up policy.

Enable `openssl` to load a `BrainpoolP256PublicKey` from a trusted SubjectPublicKeyInfo PEM or a validated certificate's public key. The provider checks the curve and key at commissioning and verifies the original signed bytes. The gateway checks the recipient, algorithm identifier, freshness, rate limit and replay state.

`BrainpoolP256SigningKey` accepts a provisioned OpenSSL private-key handle or a noninteractive PEM. The GWA uses it to sign the wake-up prefix and obtain fixed-width ECDSA components.

The `tls` module binds a certificate chain to its OpenSSL signing key. Enable `async-tls` for the loopback TLS endpoint shared by the CLS and WAN transports. Each endpoint verifies its commissioned trust chain and leaf pin. The CLS gateway owns its SNI routing policy.

MSRV 1.90. [Wake-up verification](https://hupe1980.github.io/imsys/guide/wakeup/) · [Token setup and walkthrough](https://hupe1980.github.io/imsys/guide/security/) · [Gateway documentation](https://hupe1980.github.io/imsys/guide/)

Licensed under MIT OR Apache-2.0.
