//// A scalar subset of cppTango's TangoTest device.

import tango/server
import tango/state
import tango/types
import tango/value

pub const device_name = "sys/tg_test/1"

pub const default_port = 10_002

type DeviceState {
  DeviceState(
    mode: state.DeviceState,
    echo_mode: Bool,
    writes: List(#(String, value.Value)),
  )
}

// Only declare commands that exist on the reference TangoTest device. DevUChar
// is an attribute type there, not an echo command.
const echo_specs = [
  #("DevBoolean", types.Boolean),
  #("DevDouble", types.Float64),
  #("DevFloat", types.Float32),
  #("DevLong", types.Long),
  #("DevLong64", types.Long64),
  #("DevShort", types.Short),
  #("DevString", types.Text),
  #("DevULong", types.UnsignedLong),
  #("DevULong64", types.UnsignedLong64),
  #("DevUShort", types.UnsignedShort),
]

// Fixed readbacks make the demo reproducible without TangoTest's data generator.
const scalar_specs = [
  #("boolean_scalar", types.Boolean, value.Boolean(False)),
  #("double_scalar", types.Float64, value.Float64(0.0)),
  #("float_scalar", types.Float32, value.Float32(0.0)),
  #("long_scalar", types.Long, value.Long(0)),
  #("long64_scalar", types.Long64, value.Long64(0)),
  #("short_scalar", types.Short, value.Short(0)),
  #("string_scalar", types.Text, value.Text("TangoTest")),
  #("uchar_scalar", types.UnsignedChar, value.UnsignedChar(0)),
  #("ulong_scalar", types.UnsignedLong, value.UnsignedLong(0)),
  #("ulong64_scalar", types.UnsignedLong64, value.UnsignedLong64(0)),
  #("ushort_scalar", types.UnsignedShort, value.UnsignedShort(0)),
]

pub fn start(port: Int) -> Result(server.Server, server.StartError) {
  let device =
    server.Device(
      init: fn() { DeviceState(state.Running, False, []) },
      dev_state: fn(device) { device.mode },
      status: fn(device) {
        case device.mode {
          state.Fault -> "The device is in FAULT state."
          _ -> "The device is in RUNNING state."
        }
      },
      commands: [
        server.Command("DevVoid", types.Void, types.Void, fn(_, device) {
          Ok(#(value.Void, device))
        }),
        server.Command(
          "SwitchStates",
          types.Void,
          types.Void,
          fn(_, device: DeviceState) {
            let mode = case device.mode {
              state.Running -> state.Fault
              _ -> state.Running
            }
            Ok(#(value.Void, DeviceState(..device, mode: mode)))
          },
        ),
        ..echo_commands(echo_specs)
      ],
      attributes: [
        server.ReadWrite(
          "echo_mode",
          types.Boolean,
          fn(device: DeviceState) { Ok(value.Boolean(device.echo_mode)) },
          fn(input, device) {
            case input {
              value.Boolean(enabled) ->
                Ok(DeviceState(..device, echo_mode: enabled))
              _ ->
                Error(server.Failure(
                  "API_IncompatibleAttrDataType",
                  "Expected DevBoolean",
                ))
            }
          },
        ),
        server.ReadOnly("short_scalar_ro", types.Short, fn(_) {
          Ok(value.Short(217))
        }),
        server.ReadOnly("no_value", types.Long, fn(_) {
          Error(server.Failure(
            "API_AttrValueNotSet",
            "Read value for attribute no_value has not been updated",
          ))
        }),
        server.ReadOnly("throw_exception", types.Long, fn(_) {
          Error(server.Failure(
            "exception test",
            "here is the exception you requested",
          ))
        }),
        ..scalar_attributes(scalar_specs)
      ],
    )

  server.start(server.Config(device_name, "TangoTest", port), device)
}

fn echo_commands(
  specs: List(#(String, types.ValueType)),
) -> List(server.Command(DeviceState)) {
  case specs {
    [] -> []
    [#(name, kind), ..rest] -> [
      server.Command(name, kind, kind, fn(input, device) {
        Ok(#(input, device))
      }),
      ..echo_commands(rest)
    ]
  }
}

fn scalar_attributes(
  specs: List(#(String, types.ValueType, value.Value)),
) -> List(server.Attribute(DeviceState)) {
  case specs {
    [] -> []
    [#(name, kind, seed), ..rest] -> [
      server.ReadWrite(
        name,
        kind,
        fn(device: DeviceState) {
          case device.echo_mode {
            True -> Ok(last_write(device.writes, name, seed))
            False -> Ok(seed)
          }
        },
        fn(input, device) {
          Ok(
            DeviceState(
              ..device,
              writes: save_write(device.writes, name, input),
            ),
          )
        },
      ),
      ..scalar_attributes(rest)
    ]
  }
}

fn last_write(
  writes: List(#(String, value.Value)),
  name: String,
  seed: value.Value,
) -> value.Value {
  case writes {
    [] -> seed
    [#(key, stored), ..] if key == name -> stored
    [_, ..rest] -> last_write(rest, name, seed)
  }
}

fn save_write(
  writes: List(#(String, value.Value)),
  name: String,
  input: value.Value,
) -> List(#(String, value.Value)) {
  case writes {
    [] -> [#(name, input)]
    [#(key, _), ..rest] if key == name -> [#(name, input), ..rest]
    [head, ..rest] -> [head, ..save_write(rest, name, input)]
  }
}

pub fn main() {
  let assert Ok(listener) = start(default_port)
  echo server.ior(listener)
  server.await_shutdown(listener)
}
