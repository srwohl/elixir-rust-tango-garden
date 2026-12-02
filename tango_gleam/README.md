# Tango for Gleam

An early Erlang-targeted Gleam library for Tango Controls, with a typed
**device proxy** and **device server**. The [demo project](demo/README.md)
contains a counter server, a scalar reimplementation of TangoTest, and a
[Pixi lab with a local Tango Database, Jive, and Phoenix LiveDashboard](demo/README.md#run-the-database-lab-with-jive).

## Run the tests

From this directory, with [Pixi](https://pixi.sh/) installed:

```sh
pixi run --locked check
pixi run --locked test
```

Pixi supplies Gleam, Erlang/OTP, Elixir, Python, and PyTango. The default suite
runs both directions over real TCP on ephemeral loopback ports, without a Tango
Database. The optional lab check adds database and event coverage:

- `pixi run --locked test-proxy`: the Gleam proxy talks to a real PyTango
  device. A separate PyTango client reads back the attribute written by Gleam.
- `pixi run --locked test-server`: a stock PyTango client talks to a
  Gleam-authored device, verifies introspection and typed commands, reads and
  writes attributes, checks returned device errors, and resets it with `Init`.
- `pixi run --locked test-demo`: the Gleam proxy exercises the counter and
  TangoTest examples over TCP.
- `pixi run --locked -e lab tango-db-check`: PyTango, Gleam, and Jive's Java
  client resolve the demos through a temporary Tango Database. PyTango also
  verifies manual change events without polling or follow-up reads. The Java
  check exercises Jive's Device Info calls, and the lab checks LiveDashboard.

## Shared Tango types

- `tango/state` defines device states such as `state.On`.
- `tango/types` defines declared wire types such as `types.Text`.
- `tango/value` carries actual values such as `value.Text("hello")`.

These modules contain standard Tango types, not device-specific definitions.

## Use the proxy

```gleam
import tango/proxy

pub fn read_value() -> Result(proxy.Attribute, proxy.Error) {
  case proxy.open(proxy.Device("sys/tg_test/1")) {
    Ok(device) -> proxy.read_attribute(device, "double_scalar")
    Error(error) -> Error(error)
  }
}
```

Set `TANGO_HOST` to `host:port` to resolve a name through your Tango Database, or
use `AtDatabase(name, host, port)` to pass the endpoint explicitly. For direct
access, pass `Ior("IOR:...")` or `Corbaloc("corbaloc:iiop:host:port/object-key")`.
Opening a direct reference parses it locally; `proxy.ping` checks that it is
reachable. Each RPC uses its own TCP connection.

Commands are called by name, without importing any server code. For example,
with `tango/value` imported, call
`proxy.command(device, "DevString", value.Text("hello"))` on a TangoTest device.

The API supports scalar, string-array, and `DevVarLongStringArray` command
values, scalar attributes with read quality, and structured Tango errors. Attribute operations use
`Device_4` or `Device_5+` (a corbaloc without an IDL type assumes `Device_5`).
The default integration test covers a direct corbaloc; `tango-db-check`
separately verifies live database lookup. Other array types, images, events,
and GIOP 1.1/1.2 framing are not supported.

## Serve a device

```gleam
import tango/server
import tango/state
import tango/types
import tango/value

pub fn main() {
  let device = server.Device(
    init: fn() { 7 },
    dev_state: fn(_) { state.On },
    status: fn(_) { "Ready" },
    commands: [
      server.Command("GetCounter", types.Void, types.Long, fn(_, count) {
        Ok(#(value.Long(count), count))
      }),
    ],
    attributes: [
      server.ReadOnly("counter", types.Long, fn(count) { Ok(value.Long(count)) }),
    ],
  )

  let assert Ok(listener) =
    server.start(server.Config("test/gleam/counter", "Counter", 10001), device)
  echo server.ior(listener)
  server.await_shutdown(listener)
}
```

A stock PyTango client can connect directly:

```python
import tango

client = tango.DeviceProxy("tango://127.0.0.1:10001/test/gleam/counter#dbase=no")
print(client.read_attribute("counter").value)
print(client.command_inout("GetCounter"))
```

Each listener serves one device on loopback. Pass port `0` to let the OS choose
and call `server.port` to retrieve it. Commands and `ReadWrite` attribute
handlers can update the device state, and callbacks are serialized. `Init`
reruns the initializer. `server.stop` shuts down the listener; it also shuts
down automatically if the process that started it exits.

The server speaks GIOP 1.0 with the `Device_5` interface. Attributes are scalar
only. The library does not automatically register devices or create an admin
device; the demo lab handles registration and supplies the minimal admin
device used by Jive.

## Publish manual change events

The [counter demo](demo/src/tango_demo/counter.gleam) uses
`server.CommandWithEvents` to return `#(reply, new_state, changes)`. The server
validates the samples, commits the new state, and then publishes the declared
changes over ZeroMQ. A standalone listener started with `server.start` ignores
those changes.

To enable events in your own server, run it with
`pixi run --locked beam --events run` (the first run fetches Chumak from Hex).
Create a shared publisher with `server.start_event_publisher(tango_host)`,
attach listeners with `server.start_with_events`, and add
`server.event_subscription_command` to the
DServer you export in the Tango Database. The demo lab already does all of this.
`server.stop_event_publisher` closes the event sockets without stopping the
listeners.

With the [lab running](demo/README.md#run-the-database-lab-with-jive) and
`TANGO_HOST` set to its database address, stock PyTango can subscribe:

```python
from queue import Queue
import tango

counter = tango.DeviceProxy("test/gleam/counter")
updates = Queue()
subscription = counter.subscribe_event("count", tango.EventType.CHANGE_EVENT, updates.put)
try:
    updates.get(timeout=5)  # Initial snapshot from PyTango's SyncRead mode.
    counter.command_inout("Increment")
    change = updates.get(timeout=5)
    assert not change.err, change.errors
    print(change.attr_value.value)  # Pushed value; no second read.
finally:
    counter.unsubscribe_event(subscription)
```

Only explicit, command-triggered scalar change events are supported. The
publisher is loopback-only and subscribers discover it through a Tango Database.
ZeroMQ delivery is best-effort; there is no replay. Polling, automatic change
detection, and periodic or archive events are not implemented. The Gleam proxy
does not subscribe to events.

## How it's wired

- `src/tango/proxy.gleam` and `src/tango/server.gleam` are the typed public APIs.
- `bridge/` translates Gleam types and reuses the existing `tango_ex` codecs
  and the wire-neutral `Tango.Device.Ops` server core. It does not need Mix,
  Phoenix, PyTango, or Rust at runtime. Only event-enabled servers load Chumak.
- `scripts/beam.py` builds that small Elixir backend into a temporary directory
  and puts it on the BEAM code path. Use `pixi run beam run` instead of plain
  `gleam run` when running an application with this backend. For another local
  Gleam project, add this folder as a path dependency, activate this Pixi
  environment, and run `python /path/to/tango_gleam/scripts/beam.py run` from
  that project's directory.

For now, execution requires this repository checkout (including `tango_ex/`);
this is not yet a standalone published package.
