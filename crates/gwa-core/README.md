# gwa-core

Dispatch a signed wake-up and read a commissioned smart meter gateway's simulator profile over its mutually authenticated callback. The library runs one network attempt for an explicit three-slot `ProfileWindow`. The `gwad` service owns submission, durable timestamps, job identity and result storage.

Load `CommissionedGateway` from the administrator's credential bundle and the gateway's equipment identifier. Compare its `peer_fingerprint()` with the job's commissioned SHA-256 leaf pin. Bind the callback listener, reserve a fresh signed UTC second, then call `ReadExchange::read`. The callback must authenticate with the exact certificate that produced the pin.

The successful response contains the meter records or an explicit meter-unavailable outcome. Transport errors and malformed responses let the worker retry the read. A worker crash after the gateway serves a read can cause another read on restart. The simulator uses a read-only GET for this operation. [HTTP idempotency](https://www.rfc-editor.org/rfc/rfc9110.html#section-9.2.2) · [Simulator walkthrough](https://hupe1980.github.io/imsys/guide/services/)

Use `CallbackListener::bind` once per shared simulator address and `CommissionedGateway::read_shared` per read. The signed wake-up digest selects the pending TLS endpoint. The gateway confirms that digest again over pinned mutual TLS before the worker sends its request.

## Device information

`device_info::decode_device_info` validates the published class 32781 version 1 XML representation against the requested logical device and returns its manufacturer and firmware. The offline verifier checks both source digests before decoding. [Reproduce the published example](https://hupe1980.github.io/imsys/guide/device-info/)

Licensed under MIT OR Apache-2.0.
