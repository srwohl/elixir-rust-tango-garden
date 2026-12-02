import tango/proxy
import tango/state
import tango/value

@external(erlang, "tango_test_ffi", "reference")
fn reference() -> String

pub fn main() {
  let assert Error(proxy.InvalidAddress(_)) = proxy.open(proxy.Ior("IOR:01"))
  let assert Error(proxy.InvalidAddress(_)) =
    proxy.open(proxy.Corbaloc("corbaloc:iiop:127.0.0.1:99999/test/gleam/proxy"))
  let assert Error(proxy.InvalidArgument(_)) =
    proxy.open_with_timeout(proxy.Corbaloc(reference()), 0)

  let assert Ok(device) = proxy.open(proxy.Corbaloc(reference()))
  let assert Ok(Nil) = proxy.ping(device)
  let assert Ok("test/gleam/proxy") = proxy.name(device)
  let assert Ok(state.On) = proxy.state(device)
  let assert Ok("Ready for the Gleam proxy test") = proxy.status(device)

  let assert Ok(value.Text("hello Tango")) =
    proxy.command(device, "echo", value.Text("hello Tango"))
  let assert Ok(value.Short(-123)) =
    proxy.command(device, "echo_short", value.Short(-123))
  let assert Error(proxy.InvalidArgument(_)) =
    proxy.command(device, "echo_short", value.Short(32_768))
  let assert Ok(value.Long(7)) =
    proxy.command(device, "get_counter", value.Void)
  let assert Ok(value.Void) = proxy.command(device, "reset", value.Void)

  let assert Ok(proxy.Attribute(value.Float64(2.5), proxy.Valid)) =
    proxy.read_attribute(device, "reading")
  let assert Ok(proxy.Attribute(value.Long(7), proxy.Valid)) =
    proxy.read_attribute(device, "counter")
  let assert Error(proxy.InvalidArgument(_)) =
    proxy.write_attribute(device, "counter", value.Void)
  let assert Error(proxy.RemoteFailure([_, ..])) =
    proxy.write_attribute(device, "reading", value.Float64(3.5))
  let assert Ok(Nil) = proxy.write_attribute(device, "counter", value.Long(41))
  let assert Ok(proxy.Attribute(value.Long(41), proxy.Valid)) =
    proxy.read_attribute(device, "counter")
  let assert Error(proxy.Unsupported(_)) =
    proxy.read_attribute(device, "spectrum")
  let assert Error(proxy.RemoteFailure([
    proxy.DeviceError(reason: "API_CommandNotFound", ..),
    ..
  ])) = proxy.command(device, "not_a_command", value.Void)
  let assert Error(proxy.RemoteFailure([_, ..])) =
    proxy.read_attribute(device, "not_an_attribute")
  Nil
}
