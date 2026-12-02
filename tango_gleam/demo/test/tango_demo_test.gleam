import tango/proxy
import tango/server
import tango/state
import tango/value
import tango_demo/counter
import tango_demo/tango_test

pub fn main() {
  test_counter()
  test_tango_test()
}

fn test_counter() {
  let assert Ok(listener) = counter.start(0)
  let assert Ok(device) = proxy.open(proxy.Ior(server.ior(listener)))
  let assert Ok(state.On) = proxy.state(device)
  let assert Ok(proxy.Attribute(value.Long(0), proxy.Valid)) =
    proxy.read_attribute(device, "count")
  let assert Ok(value.Long(1)) = proxy.command(device, "Increment", value.Void)
  let assert Ok(proxy.Attribute(value.Long(1), proxy.Valid)) =
    proxy.read_attribute(device, "count")
  let assert Ok(value.Void) = proxy.command(device, "Init", value.Void)
  let assert Ok(proxy.Attribute(value.Long(0), proxy.Valid)) =
    proxy.read_attribute(device, "count")
  server.stop(listener)
}

fn test_tango_test() {
  let assert Ok(listener) = tango_test.start(0)
  let assert Ok(device) = proxy.open(proxy.Ior(server.ior(listener)))
  let assert Ok("sys/tg_test/1") = proxy.name(device)
  let assert Ok(state.Running) = proxy.state(device)
  let assert Ok(value.Text("hello")) =
    proxy.command(device, "DevString", value.Text("hello"))
  let assert Ok(value.Short(-123)) =
    proxy.command(device, "DevShort", value.Short(-123))
  let assert Ok(value.Void) = proxy.command(device, "DevVoid", value.Void)

  let assert Ok(Nil) =
    proxy.write_attribute(device, "double_scalar", value.Float64(42.5))
  let assert Ok(proxy.Attribute(value.Float64(0.0), proxy.Valid)) =
    proxy.read_attribute(device, "double_scalar")
  let assert Ok(Nil) =
    proxy.write_attribute(device, "echo_mode", value.Boolean(True))
  let assert Ok(proxy.Attribute(value.Float64(42.5), proxy.Valid)) =
    proxy.read_attribute(device, "double_scalar")
  let assert Ok(Nil) =
    proxy.write_attribute(device, "uchar_scalar", value.UnsignedChar(255))
  let assert Ok(proxy.Attribute(value.UnsignedChar(255), proxy.Valid)) =
    proxy.read_attribute(device, "uchar_scalar")

  let assert Error(proxy.RemoteFailure([
    proxy.DeviceError(reason: "API_AttrValueNotSet", ..),
    ..
  ])) = proxy.read_attribute(device, "no_value")
  let assert Error(proxy.RemoteFailure([
    proxy.DeviceError(reason: "exception test", ..),
    ..
  ])) = proxy.read_attribute(device, "throw_exception")
  let assert Ok(value.Void) = proxy.command(device, "SwitchStates", value.Void)
  let assert Ok(state.Fault) = proxy.state(device)
  let assert Ok(value.Void) = proxy.command(device, "SwitchStates", value.Void)
  let assert Ok(state.Running) = proxy.state(device)
  let assert Ok(value.Void) = proxy.command(device, "SwitchStates", value.Void)

  let assert Ok(value.Void) = proxy.command(device, "Init", value.Void)
  let assert Ok(state.Running) = proxy.state(device)
  let assert Ok(proxy.Attribute(value.Boolean(False), proxy.Valid)) =
    proxy.read_attribute(device, "echo_mode")
  let assert Ok(Nil) =
    proxy.write_attribute(device, "echo_mode", value.Boolean(True))
  let assert Ok(proxy.Attribute(value.Float64(0.0), proxy.Valid)) =
    proxy.read_attribute(device, "double_scalar")
  server.stop(listener)
}
