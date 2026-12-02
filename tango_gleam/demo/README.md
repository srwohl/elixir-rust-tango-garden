# Tango device demos in Gleam

This is a separate Gleam project that imports [`tango_gleam`](../README.md) as
a path dependency. Run both devices with a local Tango Database, Jive, and
Phoenix LiveDashboard, or start either device on its own without a database.

## Run the database lab with Jive

From `tango_gleam/`:

```sh
pixi run --locked -e lab tango-lab
```

Pixi installs MySQL, Tango `Databaseds`, Jive, and Java in the optional `lab`
environment. The task starts a fresh local database on `127.0.0.1:10000`,
registers and exports both Gleam demos, then opens Jive against that database.

Open [Phoenix LiveDashboard](http://127.0.0.1:4040/dashboard) to inspect the
BEAM VM running the demos: processes, ports, ETS, applications, memory, and
run-queue metrics. Search for `Tango device` on the **Processes** page to find
both demos and their admin device. The dashboard runs in the demo VM and binds
only to loopback. The first run fetches locked Phoenix dependencies from Hex.
Use `--dashboard-port 4041` to change the web port, or `--no-dashboard` to skip
both the dependency build and web server. `--headless` skips only Jive.

In Jive's device tree, browse `test/gleam/counter` or `sys/tg_test/1`. The lab
also exports a minimal `DServer` so Jive's Device Info view can show polling
status (none configured). It does not implement polling control, restart,
or other server administration commands.

From another terminal, while the lab runs:

```sh
TANGO_HOST=127.0.0.1:10000 pixi run --locked python
```

```python
import tango

counter = tango.DeviceProxy("test/gleam/counter")
print(counter.command_inout("Increment"))

device = tango.DeviceProxy("sys/tg_test/1")
print(device.read_attribute("float_scalar").value)
```

There is no `#dbase=no` here: these names are resolved by the Tango Database.
Press Ctrl+C in the lab terminal to stop the processes and discard the
lab's database. It does not reuse or modify an existing database. Use
`pixi run --locked -e lab tango-lab --port 10010` if port `10000` is already
in use and set `TANGO_HOST` to that port in your other terminal. Add
`--headless` to run without Jive (which needs a graphical session).

The headless integration check covers database lookup and device calls from
PyTango, Gleam, and the Java Tango client shipped with Jive. It also checks
that LiveDashboard can see both demo processes and that PyTango receives two
pushed counter updates without polling or a follow-up read:

```sh
pixi run --locked -e lab tango-db-check
```

## Subscribe to counter changes

In the same PyTango session, subscribe to `count` and run `Increment`:

```python
from queue import Queue

events = Queue()
subscription = counter.subscribe_event("count", tango.EventType.CHANGE_EVENT, events.put)
try:
    print("Initial count:", events.get(timeout=5).attr_value.value)
    counter.command_inout("Increment")
    pushed = events.get(timeout=5)
    assert not pushed.err, pushed.errors
    print("Pushed count:", pushed.attr_value.value)
    assert not counter.polling_status()
finally:
    counter.unsubscribe_event(subscription)
```

PyTango fetches the initial snapshot during subscription. After that, the new
count comes from ZeroMQ: `Increment` explicitly emits it after updating the
counter. No polling is configured. The lab only supports manual scalar change
events, and only the counter declares one. Chumak is fetched from Hex on the
first lab run, including when `--no-dashboard` is set.

## Run a demo without the database

From `tango_gleam/`, start either server with Pixi and leave that terminal open:

| Device | Command | PyTango address |
|---|---|---|
| [Counter](src/tango_demo/counter.gleam) | `pixi run --locked demo-counter` | `tango://127.0.0.1:10001/test/gleam/counter#dbase=no` |
| [TangoTest](src/tango_demo/tango_test.gleam) | `pixi run --locked demo-tango-test` | `tango://127.0.0.1:10002/sys/tg_test/1#dbase=no` |

Each server prints its direct IOR on startup. Stop it with Ctrl+C. For a
shorter example, start the counter and try this from another terminal:

```sh
pixi run --locked python -c 'import tango; d = tango.DeviceProxy("tango://127.0.0.1:10001/test/gleam/counter#dbase=no"); print(d.command_inout("Increment")); print(d.read_attribute("count").value)'
```

`Increment` advances the device state and returns the new count. `count` is
read-only, and the built-in `Init` command resets it to zero. Standalone demos
serve commands and attributes only; use the lab to subscribe to events.

## Try TangoTest

With `demo-tango-test` running, start Python using `pixi run --locked python`:

```python
import tango

device = tango.DeviceProxy("tango://127.0.0.1:10002/sys/tg_test/1#dbase=no")
print(device.command_inout("DevString", "hello from PyTango"))
device.write_attribute("echo_mode", True)
device.write_attribute("double_scalar", 42.5)
print(device.read_attribute("double_scalar").value)  # 42.5

device.command_inout("SwitchStates")
print(device.state())  # FAULT
```

This is a **scalar reimplementation**, not a drop-in replacement for all of
cppTango's [TangoTest](https://gitlab.com/tango-controls/TangoTest). It covers the
10 scalar echo commands, `DevVoid`, `SwitchStates`, the eleven standard
read/write scalar attributes, `short_scalar_ro`, `echo_mode`, `no_value`, and
`throw_exception`. The command names and attribute types were checked against
TangoTest 3.14. With echo mode off, reads return deterministic demo values
rather than running TangoTest's data generator. Array and compound commands,
spectra, images, enums, special write-only and linked attributes, timestamps,
Tango pipes, events, and diagnostic/crash commands are not implemented.

Run `pixi run --locked test-demo` from `tango_gleam/` to exercise both demo devices
through the Gleam proxy on ephemeral ports. The full `test` task also runs the
library's PyTango interoperability tests.
