//// A synchronous Tango Controls client for the Erlang target.

import tango/state
import tango/value

/// An address is either a device name resolved by the Tango Database or a
/// direct CORBA reference. `Device` gets the database endpoint from TANGO_HOST.
pub type Address {
  Device(name: String)
  AtDatabase(name: String, host: String, port: Int)
  Ior(reference: String)
  Corbaloc(reference: String)
}

/// A resolved device address and per-call timeout. Each operation opens and
/// closes its own TCP socket, so there is no connection to close or share.
pub type Proxy

pub type Quality {
  Valid
  Invalid
  AlarmQuality
  Changing
  Warning
}

pub type Attribute {
  Attribute(value: value.Value, quality: Quality)
}

pub type DeviceError {
  DeviceError(
    reason: String,
    description: String,
    origin: String,
    severity: String,
  )
}

pub type Error {
  InvalidAddress(message: String)
  InvalidArgument(message: String)
  TransportError(message: String)
  ProtocolError(message: String)
  Unsupported(message: String)
  NoAttributeValue(quality: Quality)
  RemoteFailure(errors: List(DeviceError))
}

/// Resolve the address with a 5-second TCP connect/receive timeout. Direct
/// references are parsed locally; use `ping` to verify reachability.
pub fn open(address: Address) -> Result(Proxy, Error) {
  open_with_timeout(address, 5000)
}

@external(erlang, "Elixir.TangoGleam.Proxy", "open_with_timeout")
pub fn open_with_timeout(
  address: Address,
  timeout_ms: Int,
) -> Result(Proxy, Error)

@external(erlang, "Elixir.TangoGleam.Proxy", "ping")
pub fn ping(proxy: Proxy) -> Result(Nil, Error)

@external(erlang, "Elixir.TangoGleam.Proxy", "name")
pub fn name(proxy: Proxy) -> Result(String, Error)

@external(erlang, "Elixir.TangoGleam.Proxy", "state")
pub fn state(proxy: Proxy) -> Result(state.DeviceState, Error)

@external(erlang, "Elixir.TangoGleam.Proxy", "status")
pub fn status(proxy: Proxy) -> Result(String, Error)

/// Run a command by its Tango name. No server code or shared definition is required.
@external(erlang, "Elixir.TangoGleam.Proxy", "command")
pub fn command(
  proxy: Proxy,
  name: String,
  input: value.Value,
) -> Result(value.Value, Error)

/// Read a scalar attribute from the device, not from its polling cache.
@external(erlang, "Elixir.TangoGleam.Proxy", "read_attribute")
pub fn read_attribute(proxy: Proxy, name: String) -> Result(Attribute, Error)

/// Write a scalar attribute using the supplied Tango type, not an inferred type.
@external(erlang, "Elixir.TangoGleam.Proxy", "write_attribute")
pub fn write_attribute(
  proxy: Proxy,
  name: String,
  value: value.Value,
) -> Result(Nil, Error)
