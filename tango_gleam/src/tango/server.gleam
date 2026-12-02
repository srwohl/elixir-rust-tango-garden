//// Serve a Tango Device_5 with Gleam callbacks on the Erlang target.

import tango/state
import tango/types
import tango/value

/// The listener binds to loopback. Pass port `0` for an ephemeral port.
/// `name` is the Tango device name (for example `test/gleam/counter`).
pub type Config {
  Config(name: String, class: String, port: Int)
}

/// Return a failure to the remote client without changing the device state.
pub type Failure {
  Failure(reason: String, description: String)
}

/// A manually emitted scalar change event; the runtime stamps its time and quality.
pub type Change {
  Change(attribute: String, value: value.Value)
}

pub type Command(state) {
  Command(
    name: String,
    input: types.ValueType,
    output: types.ValueType,
    run: fn(value.Value, state) -> Result(#(value.Value, state), Failure),
  )
  /// Changes are submitted after the new state is committed. On a listener
  /// started without an event publisher, the changes are ignored.
  CommandWithEvents(
    name: String,
    input: types.ValueType,
    output: types.ValueType,
    run: fn(value.Value, state) ->
      Result(#(value.Value, state, List(Change)), Failure),
  )
}

pub type Attribute(state) {
  ReadOnly(
    name: String,
    value_type: types.ValueType,
    read: fn(state) -> Result(value.Value, Failure),
  )
  ReadWrite(
    name: String,
    value_type: types.ValueType,
    read: fn(state) -> Result(value.Value, Failure),
    write: fn(value.Value, state) -> Result(state, Failure),
  )
}

/// Callbacks for one device are serialized. `init` runs at startup and when
/// the built-in Tango `Init` command is called. Successful writes and commands
/// replace the device state; reads do not mutate it.
pub type Device(state) {
  Device(
    init: fn() -> state,
    dev_state: fn(state) -> state.DeviceState,
    status: fn(state) -> String,
    commands: List(Command(state)),
    attributes: List(Attribute(state)),
  )
}

pub type Server

/// A loopback ZeroMQ publisher shared by devices registered under one DServer.
/// It is owned by the process that started it.
pub type EventPublisher

pub type StartError {
  InvalidConfig(message: String)
  ListenFailed(message: String)
  StartupFailed(message: String)
}

/// Start serving one device. The server shuts down when the calling process
/// exits, or when `stop` is called. Keep that process alive while serving.
@external(erlang, "Elixir.TangoGleam.Server", "start")
pub fn start(
  config: Config,
  device: Device(state),
) -> Result(Server, StartError)

/// Open the event and heartbeat sockets. `tango_host` is the Database's
/// `host:port`, used for Tango topic names. Requires the optional ZMQ runtime.
@external(erlang, "Elixir.TangoGleam.Server", "start_event_publisher")
pub fn start_event_publisher(
  tango_host: String,
) -> Result(EventPublisher, StartError)

/// Close the ZeroMQ sockets without stopping the device listeners.
@external(erlang, "Elixir.TangoGleam.Server.EventPublisher", "stop")
pub fn stop_event_publisher(publisher: EventPublisher) -> Nil

/// Start a listener and declare which of its attributes can emit change events.
@external(erlang, "Elixir.TangoGleam.Server", "start_with_events")
pub fn start_with_events(
  config: Config,
  device: Device(state),
  publisher: EventPublisher,
  change_attributes: List(String),
) -> Result(Server, StartError)

/// Include this command on the registered DServer device so stock Tango
/// clients can discover the event sockets and subscribe.
pub fn event_subscription_command(publisher: EventPublisher) -> Command(state) {
  Command(
    "ZmqEventSubscriptionChange",
    types.StringArray,
    types.LongStringArray,
    fn(input, context) {
      case input {
        value.StringArray(args) ->
          case negotiate_event(publisher, args) {
            Ok(reply) -> Ok(#(reply, context))
            Error(error) -> Error(error)
          }
        _ -> Error(Failure("API_WrongEventData", "Expected DevVarStringArray"))
      }
    },
  )
}

@external(erlang, "Elixir.TangoGleam.Server.EventPublisher", "negotiate")
fn negotiate_event(
  publisher: EventPublisher,
  args: List(String),
) -> Result(value.Value, Failure)

@external(erlang, "Elixir.TangoGleam.Server", "port")
pub fn port(server: Server) -> Int

/// The Tango server identifier reported through device metadata and used for
/// database registration. The administrative device name is `dserver/<id>`.
@external(erlang, "Elixir.TangoGleam.Server", "server_id")
pub fn server_id(server: Server) -> String

/// A direct GIOP 1.0 IOR for the device. Starting the server does not register
/// it in a Tango Database.
@external(erlang, "Elixir.TangoGleam.Server", "ior")
pub fn ior(server: Server) -> String

@external(erlang, "Elixir.TangoGleam.Server", "stop")
pub fn stop(server: Server) -> Nil

/// Keep the calling process alive until the listener shuts down.
@external(erlang, "Elixir.TangoGleam.Server", "await_shutdown")
pub fn await_shutdown(server: Server) -> Nil
