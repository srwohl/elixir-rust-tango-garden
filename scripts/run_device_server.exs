# Run a pure-Elixir Tango device server as a long-lived "instance" you can
# connect to from a real Tango client.
#
# Env vars:
#   DEV_NAME        device name returned by Device::name() (default tango-elixir-test-device)
#   OBJECT_KEY      CORBA object key in the IOR (default elixir/dev)
#   BIND_IP         interface to listen on (default 0.0.0.0)
#   PORT            TCP port, 0 = ephemeral (default 0)
#   ADVERTISE_HOST  host put into the IOR (default 127.0.0.1)
#   IOR_FILE        if set, write the stringified IOR here
#   TANGO_HOST      if set (host:port), register DEV_NAME in that Tango Database
#   TANGO_TRACE     if set (e.g. 1), log every dispatched operation to stderr
#
# Example (IOR rendezvous, no DB):
#   IOR_FILE=/work/interop/tango/elixir.ior mix run scripts/run_device_server.exs
# Example (register in a live DB so a stock client resolves it by name):
#   DEV_NAME=sys/elixir/1 TANGO_HOST=localhost:10000 mix run scripts/run_device_server.exs

defmodule DemoDevice do
  @behaviour Tango.Device

  @impl true
  def init(opts), do: %{name: Keyword.fetch!(opts, :name), state: :ON, counter: 0}

  @impl true
  def name(s), do: s.name

  @impl true
  def dev_state(s), do: s.state

  @impl true
  def status(s), do: "Pure-Elixir Tango device, state #{s.state}, counter #{s.counter}"

  @impl true
  # Declared so Jive's command panel lists them (CmdArgType: VOID=0, LONG=3,
  # STRING=8). State/Status/Init are added automatically by the server.
  def commands(_s) do
    [
      %{cmd_name: "Echo", level: :OPERATOR, in_type: 8, out_type: 8,
        in_type_desc: "Any string", out_type_desc: "The same string"},
      %{cmd_name: "Increment", level: :OPERATOR, in_type: 0, out_type: 3,
        in_type_desc: "none", out_type_desc: "Incremented counter"}
    ]
  end

  @impl true
  # A single read-only scalar so a stock client (Jive) can subscribe to change
  # events on sys/elixir/1/reading.
  def attributes(_s) do
    [%{name: "reading", data_type: :dev_double, data_format: :SCALAR, writable: :READ}]
  end

  @impl true
  # Time-based value so every read returns something fresh to publish as an event.
  def read_attribute("reading", _s) do
    {:ok, :math.sin(System.monotonic_time(:millisecond) / 1000.0)}
  end

  def read_attribute(name, _s) do
    {:error,
     Tango.DevFailed.new([
       %Tango.DevError{
         reason: "API_AttrNotFound",
         severity: :ERR,
         desc: "No attribute #{name}",
         origin: "DemoDevice"
       }
     ])}
  end

  @impl true
  def command_inout("Echo", argin, s), do: {:ok, argin, s}

  def command_inout("Increment", _argin, s) do
    s = %{s | counter: s.counter + 1}
    {:ok, {:dev_long, s.counter}, s}
  end

  def command_inout(cmd, _argin, s) do
    failure =
      Tango.DevFailed.new([
        %Tango.DevError{
          reason: "API_CommandNotFound",
          severity: :ERR,
          desc: "No command #{cmd}",
          origin: "DemoDevice"
        }
      ])

    {:error, failure, s}
  end
end

name = System.get_env("DEV_NAME", "tango-elixir-test-device")
object_key = System.get_env("OBJECT_KEY", "elixir/dev")
bind_ip = System.get_env("BIND_IP", "0.0.0.0")
port = String.to_integer(System.get_env("PORT", "0"))
advertise_host = System.get_env("ADVERTISE_HOST", "127.0.0.1")
ior_file = System.get_env("IOR_FILE")
tango_host = System.get_env("TANGO_HOST")

{:ok, ip} = :inet.parse_address(String.to_charlist(bind_ip))

{:ok, srv} =
  Tango.DeviceServer.start_link(
    device: DemoDevice,
    device_args: [name: name],
    object_key: object_key,
    ip: ip,
    port: port
  )

actual_port = Tango.DeviceServer.port(srv)
ior = Tango.DeviceServer.ior(srv, host: advertise_host)

IO.puts("== Elixir Tango DeviceServer ==")
IO.puts("name        : #{name}")
IO.puts("listening   : #{bind_ip}:#{actual_port}")
IO.puts("object_key  : #{object_key}")
IO.puts("advertised  : #{advertise_host}:#{actual_port}")
IO.puts("IOR         : #{ior}")

if ior_file do
  File.write!(ior_file, ior)
  IO.puts("wrote IOR   : #{ior_file}")
end

if tango_host do
  result =
    Tango.DeviceServer.register(srv,
      tango_host: tango_host,
      host: advertise_host,
      device_name: name,
      class: "ElixirDevice",
      server: "ElixirServer/test"
    )

  IO.puts("register    : #{inspect(result)} (in DB #{tango_host})")
end

# Push a change event on `reading` every second. push_change_event is a no-op
# until a client subscribes (which lazily starts the ZMQ PUB sockets), so this
# is harmless when nobody is listening.
spawn(fn ->
  Stream.interval(1000)
  |> Enum.each(fn _ -> Tango.DeviceServer.push_change_event(srv, "reading") end)
end)

IO.puts("ready - Ctrl-C to stop (publishing change events on '#{name}/reading')")
Process.sleep(:infinity)
