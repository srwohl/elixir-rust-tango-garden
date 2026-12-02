import tango/proxy
import tango/server
import tango/state
import tango/types
import tango/value

@external(erlang, "tango_test_ffi", "server_ready")
fn ready(port: Int) -> Nil

@external(erlang, "tango_test_ffi", "await_stop")
fn await_stop() -> Nil

pub fn main() {
  let device =
    server.Device(
      init: fn() { 7 },
      dev_state: fn(_) { state.On },
      status: fn(_) { "Ready from Gleam" },
      commands: [
        server.Command("Echo", types.Text, types.Text, fn(input, state) {
          Ok(#(input, state))
        }),
        server.Command(
          "EchoStrings",
          types.StringArray,
          types.StringArray,
          fn(input, state) { Ok(#(input, state)) },
        ),
        server.Command("Add", types.Long, types.Long, fn(input, state) {
          case input {
            value.Long(increment) if increment >= 0 -> {
              let next = state + increment
              Ok(#(value.Long(next), next))
            }
            _ ->
              Error(server.Failure(
                "NegativeIncrement",
                "Expected a positive increment",
              ))
          }
        }),
      ],
      attributes: [
        server.ReadWrite(
          "counter",
          types.Long,
          fn(state) { Ok(value.Long(state)) },
          fn(input, _) {
            case input {
              value.Long(count) -> Ok(count)
              _ -> Error(server.Failure("WrongType", "Expected DevLong"))
            }
          },
        ),
        server.ReadOnly("reading", types.Float64, fn(_) {
          Ok(value.Float64(2.5))
        }),
      ],
    )

  let assert Error(server.InvalidConfig(_)) =
    server.start(server.Config("invalid", "GleamCounter", 0), device)
  let assert Ok(listener) =
    server.start(server.Config("test/gleam/Counter", "GleamCounter", 0), device)
  let port = server.port(listener)
  let assert Error(server.ListenFailed(_)) =
    server.start(
      server.Config("test/gleam/second", "GleamCounter", port),
      device,
    )

  let assert Ok(client) = proxy.open(proxy.Ior(server.ior(listener)))
  let assert Ok(Nil) = proxy.ping(client)
  let assert Ok(value.StringArray(["one", "two"])) =
    proxy.command(client, "EchoStrings", value.StringArray(["one", "two"]))
  let assert Error(proxy.RemoteFailure([
    proxy.DeviceError(reason: "API_IncompatibleCmdArgumentType", ..),
    ..
  ])) = proxy.command(client, "Add", value.Short(3))
  let assert Error(proxy.RemoteFailure([
    proxy.DeviceError(reason: "API_IncompatibleAttrDataType", ..),
    ..
  ])) = proxy.write_attribute(client, "counter", value.Short(3))
  ready(port)
  await_stop()
  server.stop(listener)
  server.await_shutdown(listener)
  server.stop(listener)
  let assert Error(proxy.TransportError(_)) = proxy.ping(client)
  Nil
}
