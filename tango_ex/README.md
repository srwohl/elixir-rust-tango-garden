# Tango

**TODO: Add description**

## Installation

If [available in Hex](https://hex.pm/docs/publish), the package can be installed
by adding `tango_ex` to your list of dependencies in `mix.exs`:

```elixir
def deps do
  [
    {:tango_ex, "~> 0.1.0"}
  ]
end
```

## Standard Tango change events

`Tango.Server` uses IIOP for the admin subscription handshake and ZeroMQ for
change events and heartbeats. Mix supplies the pure-Erlang `chumak` dependency;
the server opens the event sockets on demand. The default event address is
`127.0.0.1`; set `event_host` explicitly if another address is needed.

## Optional TNP/QUIC listener

The default `Tango.Server` RPC listener remains IIOP. To try the loopback TNP/1 profile,
add `{:quicer, "== 0.4.12"}` to the consuming application's dependencies (or
build this project with `MIX_ENV=quic`). Then pass `quic: [cert: cert_path,
key: key_path, port: 0]` to `Tango.Server.start_link/1`. It serves the same Tango
device and admin processes as IIOP; no custom device callback is needed for the
second listener. The client must trust the lab CA explicitly; the certificate
must be valid for `127.0.0.1` and QUIC negotiates ALPN `tnp/1`.

Against a Database that implements `DbExportDeviceEndpoints` and
`DbImportDeviceEndpoints`, `Tango.Db.EndpointPublication.start(server, db,
host: "localhost", version: "5")` publishes offers for the already-defined
objects and withdraws them on `stop/1`, publisher owner exit, or IIOP listener
loss. `Tango.Db.import_device_endpoints/3` reads the ordered candidates; it does
not connect or apply a plaintext fallback policy. The legacy `Tango.DeviceProxy`
continues using IIOP. The TNP listener is deliberately limited to the lab wire
profile; it does not expose the full device or event API over QUIC yet.

### Run the TNP/1 conformance suite

From `tango_ex/`, with the native `quicer` build prerequisites installed:

```sh
MIX_ENV=quic mix deps.get --check-locked
MIX_ENV=quic QUICER_DOWNLOAD_FROM_RELEASE=1 QUICER_TLS_VER=quictls \
  mix test --include quic test/tango/wire/tnp_conformance_test.exs
```

The suite sends hand-calculated byte vectors over a verified QUIC connection to
`Tango.Server`. It checks the TNP frames before encryption/after decryption,
including headers and CDR payloads, not the encrypted UDP packets. It also checks
negotiation, split and combined writes, frame limits, closure on framing errors,
shared IIOP/QUIC state, and TLS trust and ALPN rejection. No Database, Python,
Gleam, or separate lab app is needed. The first run may compile the native NIF.
Without `--include quic`, the same test file runs only the codec check.

Documentation can be generated with [ExDoc](https://github.com/elixir-lang/ex_doc)
and published on [HexDocs](https://hexdocs.pm). Once published, the docs can
be found at <https://hexdocs.pm/tango_ex>.

