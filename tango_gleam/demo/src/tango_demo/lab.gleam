//// Launch both demos for the Pixi database lab.

import tango/server
import tango/state
import tango/types
import tango/value
import tango_demo/counter
import tango_demo/tango_test

@external(erlang, "tango_lab_ffi", "tango_host")
fn tango_host() -> String

@external(erlang, "tango_lab_ffi", "start_dashboard")
fn start_dashboard() -> Result(Nil, String)

@external(erlang, "tango_lab_ffi", "publish")
fn publish(server_id: String, references: List(String)) -> Nil

pub fn main() {
  let assert Ok(publisher) = server.start_event_publisher(tango_host())
  let assert Ok(counter_server) = counter.start_with_events(0, publisher)
  let assert Ok(test_server) = tango_test.start(0)
  let server_id = server.server_id(counter_server)
  let assert Ok(admin_server) = start_admin(server_id, publisher)
  let assert Ok(Nil) = start_dashboard()
  publish(server_id, [
    server.ior(counter_server),
    server.ior(test_server),
    server.ior(admin_server),
  ])
  server.await_shutdown(test_server)
}

fn start_admin(
  server_id: String,
  publisher: server.EventPublisher,
) -> Result(server.Server, server.StartError) {
  // Jive asks the DServer for the polling status even when no polling exists.
  let admin =
    server.Device(
      init: fn() { Nil },
      dev_state: fn(_) { state.On },
      status: fn(_) { "Demo server; no polling configured" },
      commands: [
        server.event_subscription_command(publisher),
        server.Command(
          "DevPollStatus",
          types.Text,
          types.StringArray,
          fn(input, context) {
            case input {
              value.Text(name)
                if name == counter.device_name || name == tango_test.device_name
              -> Ok(#(value.StringArray([]), context))
              _ ->
                Error(server.Failure(
                  "API_DeviceNotFound",
                  "Device is not in the lab",
                ))
            }
          },
        ),
      ],
      attributes: [],
    )
  server.start(server.Config("dserver/" <> server_id, "DServer", 0), admin)
}
