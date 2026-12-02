//// A minimal stateful Tango device: one command and one attribute.

import tango/server
import tango/state
import tango/types
import tango/value

pub const device_name = "test/gleam/counter"

pub const default_port = 10_001

pub fn start(port: Int) -> Result(server.Server, server.StartError) {
  server.start(server.Config(device_name, "GleamCounter", port), device())
}

pub fn start_with_events(
  port: Int,
  publisher: server.EventPublisher,
) -> Result(server.Server, server.StartError) {
  server.start_with_events(
    server.Config(device_name, "GleamCounter", port),
    device(),
    publisher,
    ["count"],
  )
}

fn device() -> server.Device(Int) {
  server.Device(
    init: fn() { 0 },
    dev_state: fn(_) { state.On },
    status: fn(_) { "Ready to count" },
    commands: [
      server.CommandWithEvents(
        "Increment",
        types.Void,
        types.Long,
        fn(_, count) {
          let next = count + 1
          let incremented = value.Long(next)
          Ok(#(incremented, next, [server.Change("count", incremented)]))
        },
      ),
    ],
    attributes: [
      server.ReadOnly("count", types.Long, fn(count) { Ok(value.Long(count)) }),
    ],
  )
}

pub fn main() {
  let assert Ok(listener) = start(default_port)
  echo server.ior(listener)
  server.await_shutdown(listener)
}
