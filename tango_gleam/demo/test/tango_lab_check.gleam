import tango/proxy
import tango/state
import tango/value
import tango_demo/counter
import tango_demo/tango_test

pub fn main() {
  let assert Ok(counter_device) = proxy.open(proxy.Device(counter.device_name))
  let assert Ok(value.Long(1)) =
    proxy.command(counter_device, "Increment", value.Void)
  let assert Ok(proxy.Attribute(value.Long(1), proxy.Valid)) =
    proxy.read_attribute(counter_device, "count")

  let assert Ok(test_device) = proxy.open(proxy.Device(tango_test.device_name))
  let assert Ok(state.Running) = proxy.state(test_device)
  let assert Ok(value.Text("through the database")) =
    proxy.command(test_device, "DevString", value.Text("through the database"))
  let assert Ok(Nil) =
    proxy.write_attribute(test_device, "echo_mode", value.Boolean(True))
  let assert Ok(Nil) =
    proxy.write_attribute(test_device, "float_scalar", value.Float32(1.5))
  let assert Ok(proxy.Attribute(value.Float32(1.5), proxy.Valid)) =
    proxy.read_attribute(test_device, "float_scalar")
  Nil
}
