# `tango-server`

`tango-server` is a Rust runtime for authoring Tango device servers. Write device state and callbacks against Rust types; choose listeners, TLS, and Tango Database registration at startup. The runtime and its publication details are still being prepared for release.

## Author and run a device

Use `#[tango_server::device]` for fixed members. With the default features, this is a complete device binary:

```rust
#[derive(Default)]
struct Thermometer;

#[tango_server::device]
impl Thermometer {
    #[attribute(unit = "degC")]
    fn temperature(&self) -> f64 {
        21.5
    }
}

tango_server::run_server! {
    server = "thermometer/1",
    "sys/thermometer/1" => Thermometer,
}
```

The `#[device]` macro generates `Thermometer::class()` and a default `DeviceImpl`. The `#[attribute]` and `#[command]` annotations belong on methods in the same inherent `impl`; they are not standalone macros. Use `#[device(manual_impl)]` to supply your own `DeviceImpl`, or `#[device(crate = your_alias)]` after renaming `tango-server` in Cargo.

- **Attributes:** infer types from the getter. Use `write = method` for a setter, `is_allowed = method` for request checks, and `name = "..."` to override the Rust name. Return a plain value, `Result<T, DevFailed>`, or `AttrValue<T>` (optionally in a `Result`) to supply quality or time. `Vec<T>` requires `max_dim_x`; `Image<T>` requires `max_dim_x` and `max_dim_y`. `label`, `unit`, `min_value`, and `max_value` are string defaults that the Database can override. Ranges are discovery metadata, not enforcement.
- **Commands:** use zero or one Tango input and a typed return value (`()` maps to `DevVoid`). Optionally specify `name` or `is_allowed`. Setters and commands can take a trailing `&DeviceContext<'_>` without changing their wire signature.
- **Lifecycle:** omit hooks for simple devices. Use `#[init]` and `#[delete]` for startup and cleanup. An init hook can take `&DeviceContext<'_>` to read resolved properties or bind an event publisher. Declare a compiled property default with `#[tango_server::device(property(name = "offset", default = "0"))]` on the `impl`.

### Explicit registration

For data-driven members or authoring without macros, implement `device::DeviceImpl` and build a `device_class::DeviceClassSpec`. Register attributes with `DeviceClassSpec::attribute` and `attribute::TypedAttribute::scalar`, `spectrum`, or `image`. Read callbacks return `T`, `Vec<T>`, or row-major `Image<T>` respectively. `with_setter` and `with_write` use the same Rust types on input. Use `try_scalar`, `try_spectrum`, or `try_image` for fallible reads or custom quality/timestamps. For commands, `device_class::CommandSpec::typed` infers the Tango types from the callback. The `LongAttribute` and `scalar_long_attribute` builders still work; direct inserts into the public `attributes` map take an erased `AttributeSpec` (`.into()`).

Annotations generate the same registrations. You can extend a generated class with the builder before startup; dynamic registration on a live instance is not supported.

### Launch a class

`run_server!` is shorthand for a single device with `Default` and a `class()` method. For custom construction or several devices, use `ServerBuilder` directly. For example, replace the `run_server!` invocation above with:

```rust
fn main() -> Result<(), tango_server::ServerError> {
    tango_server::ServerBuilder::new("thermometer/1")
        .device("sys/thermometer/1", Thermometer::class(), Thermometer)
        .run()
}
```

`ServerBuilder::class` registers multiple instances together; use it for classes that opt into `SerialModel::ByClass` (the default is `ByDevice`). Embedded applications can `bind` with a `ServerConfig`, inspect the bound addresses, and call `serve_until` with their own shutdown signal.

## Cargo features and listeners

| Feature | What it enables |
| --- | --- |
| `runner` (default) | IIOP listeners, optional Tango Database registration, and CLI startup/shutdown. |
| `macros` (default) | Device annotations, independent of the runner and transport. |
| `giop-quic` | GIOP over QUIC in addition to IIOP. Enables `runner`. |
| `events` | Standard Tango change events over ZeroMQ. Enables `runner`. |

IIOP defaults to `127.0.0.1:0`; use `--iiop ADDR` to choose another loopback address. Without a Database, the direct IIOP object key is the registered device name. The runner prints `READY iiop=127.0.0.1:<port>` and adds `quic=<address>` if QUIC is enabled. Ctrl-C (or SIGTERM on Unix) stops the runner.

Build your application with `tango-server`'s `giop-quic` feature to enable `--quic`. For a loopback launch, pass the following arguments to your device executable (replace the PEM paths with your own):

```text
--quic 127.0.0.1:0 --tls-cert LEAF_PEM --tls-key KEY_PEM
```

The certificate must have IP SAN `127.0.0.1`, and clients must trust its issuing CA. `--quic` speaks GIOP only (GIOP 1.2 with ALPN `tango-giop/1`). A direct client also needs the registered object key. The listener bounds admission and message I/O and dispatches device calls off Tokio's I/O executor. An expired exchange closes the stream without cancelling or replaying dispatched work.

To opt into network QUIC, bind an IPv4 interface or `0.0.0.0` and pass `--quic-advertise IP:PORT` with an explicit unicast address. An advertised port of `0` uses the actual bound port. The certificate must match the advertised IP. IIOP and the server's Database connection remain on loopback. This profile does not authenticate clients; use it only on a trusted network or with external network access controls.

## Publish to the Tango Database

Pass `--database ADDR` at startup or set `ServerConfig::database_addr` when embedding. Database support is part of `runner`; it does not infer a server-side address from `TANGO_HOST`. Predefine each application device and `dserver/<executable>/<instance>` (class `DServer`) in the Database. The runner does not add, replace, or delete definitions.

With QUIC configured, a Database that supports endpoint publication gets GIOP/QUIC offers with opaque object keys alongside the unchanged IIOP IORs. Omit the QUIC/TLS arguments to publish only IIOP. The runner validates definitions, refuses to replace an active export, publishes the actual bound ports before `READY`, and withdraws its offers on orderly shutdown. Use a single owner per server instance: ownership checks are not atomic and forced termination can leave stale exports.

An explicit `API_CommandNotFound` on the first extended export switches registration to standard `DbExportDevice` for this startup. Direct QUIC can still work, but the Database won't advertise it. If stock SQLite acknowledges per-device withdrawal without clearing the export, the runner only uses `DbUnExportServer` after checking every live export on the instance against its own IORs.

With `giop-quic` enabled on the Rust client, `DeviceProxy::new()` prefers compatible GIOP/QUIC offers for names and aliases. Set `TANGO_QUIC_CA` to a trusted PEM bundle. Default discovery falls back to IIOP if the Database lacks the discovery command or an exported device has no compatible offer, not after a QUIC connection, trust, or identity failure. `DeviceProxy::connect_negotiated` exposes explicit `SecureOnly` and `AllowPlaintext` policies. The Database bootstrap still uses IIOP.

### Startup properties and attribute metadata

Declare named properties with `DeviceClassSpec::property("offset", ["3"])`, then read them from `context.properties()` in `DeviceImpl::init_device_with_context`. Use `get` for the raw string list or `parse::<T>` for one typed value. The older `init_device_with_properties` hook is still supported, and existing `init_device` implementations still run by default. The runner resolves **compiled defaults → Tango class values → device values** before starting workers. Without a Database, the compiled defaults work on their own. `Init` and `DevRestart` reuse the startup snapshot; restart the process to pick up external Database edits.

The same precedence applies to supported attribute metadata such as `label`, `unit`, `description`, display format, and range, alarm, and event configuration fields in discovery replies. These values do not change authored types or shapes, or enable alarm/event policy. Supported metadata can also be updated live with `set_attribute_config_*`, with Database persistence when configured. Automatic reload and runtime alarm enforcement are not implemented.

### Setpoints and memorized scalars

Modern attribute read replies include the last accepted write separately from the live measurement. Legacy carriers without write dimensions and low-level device handle reads are measurement-only.

Opt in with `TypedAttribute::memorized` and `attribute::Memorization` on a writable numeric, boolean or string scalar with a configured Database. `Restore` calls the setter after initialization; `SetpointOnly` restores the reported setpoint without calling the setter. Successful writes persist to the standard Tango `__value` attribute property. If a setter succeeds but the Database write fails or times out, the call reports a persistence error without undoing the setter or automatically retrying it.

## ZeroMQ change events

Enable `events` and configure a Database. Stock clients subscribe through the IIOP admin object. ZeroMQ carries the events even when the write that changed the value arrived over GIOP/QUIC.

- **Sampled:** the loopback sampler checks subscribed scalar `DevLong` attributes about once a second and publishes on value or quality changes. Rapid changes can coalesce. Watches live until shutdown and do not appear in `DevPollStatus` as configured Tango polling.
- **Manual:** declare `.manual_change_events()` (or `change = "manual"` on an annotated attribute) and call `ctx.push_change_event(name, value)` from a setter or command registered with `with_write_context` or `CommandSpec::typed_with_context`, or from an annotated callback with a context argument. The event service validates the name and scalar type (`i32` or `f64`). A runner without the service ignores pushes so the callback can still run.
- **Background producer:** register a `ChangeEvent<i32>` or `ChangeEvent<f64>` with `DeviceClassSpec::change_attribute`. Bind a publisher via `context.change_publisher(KEY)?` during initialization; it returns `None` when the service is disabled. The producer owns the publisher and calls `publisher.push(value)`.

A push queues a best-effort event for existing subscribers; it does not read the attribute, modify its setpoint, or start polling. The older `init_device_with_events` hook and unbound `EventPublisher` still work. There is no polling cache, configurable threshold, or negotiated event transport.

## Runtime behavior and limits

IIOP and GIOP/QUIC share registered device dispatch. Modern batch reads report per-attribute errors in the result list. Modern batch writes report `MultiDevFailed` without rolling back successful writes. In a Device_5 write/read call the read list may differ from the writes; it runs after a successful write phase in the same worker turn. Enum labels and `READ_WITH_WRITE` associations are not implemented.

The registered IIOP runtime accepts little- and big-endian GIOP 1.0–1.2 requests and sends little-endian replies. It supports identity and command/attribute discovery; with Database registration it also provides `info`, `_get_adm_name`, and admin `QueryDevice` and `DevPollStatus`. Live configuration writes, individual device restart, and cooperative locking are supported. `get_pipe_config_5` reports an empty pipe inventory. Pipe reads and writes, cache-only requests, and broader admin operations are not implemented.

For low-level embedding, set `default-features = false` and do not enable a feature that pulls in `runner`. The core, including `registry::DeviceRuntime` and the blocking IIOP binding (`blocking::serve_registered_conn` and `blocking::serve_registered`), remains independent of Tokio. Stop listeners before shutting down the runtime. Calls into handles are blocking; callbacks must not synchronously call their own worker or form cycles between workers.

## API reference and tests

Start with `device` for lifecycle and context, `attribute` and `device_class` for typed registrations, and `runner` for startup and embedding. For low-level dispatch, `tango_server::idl::server` exposes the generated versioned device traits used by `blocking::serve_conn`, while `tango_server::idl::facade` exposes the canonical adapter. Neither is needed to author a device with the builder or `#[tango_server::device]`.

From the Rust workspace, build the local API reference or run the standalone GIOP/QUIC integration test:

```sh
cargo doc --locked -p tango-server --features giop-quic,events --no-deps --open
cargo test --locked -p tango-server --features giop-quic --test giop_quic
```
