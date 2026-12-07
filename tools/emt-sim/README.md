# emt-sim

Simulate the external market participant (EMT) a gateway's processing profile delivers to. It accepts an INFO-REPORT only over TLS from the commissioned gateway's pinned leaf, opens the CMS envelope with its own key, checks the gateway's signature and prints the exact values.

```sh
cargo run --locked -p emt-sim -- serve target/services-pki/delivery/emt 127.0.0.1:41003
```

```text
RECEIVED gateway=0e5453540000000001 window=0 records=3 duplicate=false
RECORD reference_utc=900 measured_utc=902 coefficient=12355 scale=-1 status=1
```

A delivery of values it already holds is marked `duplicate=true` and kept once: each sealing uses a fresh key, so the EMT compares the signed content, not the bytes on the wire. It answers `204`, or `400` for a malformed body, `403` for a foreign peer, signature or key, and `413` for a body over 16 KiB.

Append `--ui 127.0.0.1:0` and open the printed link for the latest delivery in Wh, every delivery with its repeat count and content digest, and the refused ones. [Service walkthrough](../../site/content/guide/services.md)
