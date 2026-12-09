# `tango-tnp` (standalone experiment)

Sans-I/O codec and sessions for the TNP/1 loopback pilot and its counter profile. This is the protocol layer above a transport such as `tango-quic`. It reuses `tango-cdr` and the generated `tango-types` encoder; it has no QUIC, Tokio, TLS, or Database dependency.

## Framework integration

- **Framing:** `Frame::encode` produces a complete frame. `frame_size` checks the big-endian prefix before the driver allocates or waits for the body. `decode_frame` borrows one frame from a byte buffer and returns the remainder. On a framing error or partial frame at EOF, discard the session rather than scanning for another header.
- **Client:** give `ClientSession` the expected server identity from discovery. Build `hello`, `open`, and then `request` frames and feed each matching response back to `receive`. The client accepts one pending exchange, validates the selected settings, response ID, and device identity, and closes on an invalid peer response. A correlated `FAULT` leaves the previous phase intact. On a transport failure, discard the session and never replay a mutation with an unknown outcome.
- **Server:** use `ServerSession` for each connection. A read-only `Router` tells the session which canonical names it hosts and classifies command signatures. `ServerAction::Respond` needs no device call; `ServerAction::Invoke` hands validated work to the runtime. Dispatch it, consume it with `Invocation::respond`, and send that frame before handling the next request. The framework owns the listeners, device state, and dispatch. Device authors do not implement these protocol hooks.

The pilot supports `ping`, `_get_name`, `_get_status`, and `command_inout` for `DevVoid` → `DevVarLongArray` commands with exactly one signed `DevLong` in the reply. Each request carries an explicit target. The pilot has no attribute operations, events, general `Any`, or typed exception bodies. This crate does not wire a native device runtime or `DeviceProxy`; negotiation through the Database, endpoint publication, and IIOP fallback are outside it.

## Verification

From this directory, run `cargo test --locked`. The codec is not a Rust workspace member or a dependency of the shipped runtime. Its standalone tests use literal ping, name, and signed counter vectors and check malformed frames, records, CDR, and nested TypeCodes. The old runtime adapters and mixed-language peer tests are preserved as reference source in [`../archive/`](../archive/); they target the previous runtime, not this standalone package.
