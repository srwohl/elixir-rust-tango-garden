# `tango-quic`

Native QUIC transport for framework code. It uses Quinn and rustls on Tokio and exposes one ordered, bidirectional byte stream that implements `AsyncRead` and `AsyncWrite`. Device authors don't configure or implement this adapter. No wire protocol, CDR codec, Database lookup, or event code lives here.

## Transport contract

- `Listener::bind` accepts an IPv4 loopback address, certificate/key and the binding's ALPN (for example `tango-giop/1`). Discover the actual UDP port with `local_addr`. `accept` yields a pending admission; the framework can bound concurrent admissions and call `Incoming::open` with an absolute deadline without delaying accepts for other peers.
- `Client::new` takes explicit CA certificates only. `connect` verifies the IP SAN for `127.0.0.1` and the selected ALPN before exposing a stream. The listener also refuses missing or mismatched ALPN. This profile uses TLS 1.3 without client certificates, session resumption or 0-RTT. Only client-initiated bidirectional stream 0 is exposed; unidirectional streams and receiving datagrams are disabled.
- Byte I/O has no record boundaries. Wrap RPC reads and writes in deadlines at the binding layer. Tokio `shutdown` sends FIN only in the sending direction; `ByteStream::finish` additionally waits for transport acknowledgement so a final reply can be drained before dropping the connection. `Listener::close` stops accepting and immediately closes active connections.

The crate declares Rust 1.88 for its Quinn dependency line and the test certificate dependencies. The workspace default for the other crates is unchanged.

## Tests

From the `rust/` workspace:

```sh
cargo test --locked -p tango-quic
```

The Rust tests generate disposable certificates and use real loopback UDP without an external peer or a Tango Database.
