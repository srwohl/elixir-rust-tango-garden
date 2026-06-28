# Run the phase-08 OTP-native runtime (`Tango.Server`, the BEAM-me-up tree) as a
# long-lived instance a real Tango client can connect to — the new-tree counterpart
# of scripts/run_device_server.exs (which boots the legacy `Tango.DeviceServer`).
#
# Showcases B5: the device uses `use Tango.Device`; TANGO_TRACE attaches a
# `:telemetry` handler to the dispatch span; DASHBOARD_PORT brings up the opt-in
# Phoenix.LiveDashboard sidecar.
#
# Env vars:
#   DEV_NAME        device name returned by Device::name() (default sys/elixir/1)
#   OBJECT_KEY      CORBA object key in the IOR (default elixir/dev)
#   BIND_IP         interface to listen on (default 0.0.0.0)
#   PORT            TCP port, 0 = ephemeral (default 0)
#   ADVERTISE_HOST  host put into the IOR (default 127.0.0.1)
#   IOR_FILE        if set, write the stringified IOR here
#   TANGO_HOST      if set (host:port), register DEV_NAME + the dserver in that DB
#   TANGO_TRACE     if set (e.g. 1), log every dispatched operation via telemetry
#   DASHBOARD_PORT  if set, start Tango.Dashboard (LiveDashboard) on that port
#
# Example (register in a live DB so a stock client resolves it by name):
#   DEV_NAME=sys/elixir/1 TANGO_HOST=localhost:10000 DASHBOARD_PORT=4040 \
#     mix run scripts/run_phase08_server.exs

defmodule Demo do
  @moduledoc "A phase-08 demo device written in the B5 `use Tango.Device` idiom."
  use Tango.Device

  @impl true
  def init(opts), do: %{name: Keyword.fetch!(opts, :name), state: :ON, counter: 0}

  @impl true
  def name(s), do: s.name

  @impl true
  def dev_state(s), do: s.state

  @impl true
  def status(s), do: "Pure-Elixir phase-08 device, state #{s.state}, counter #{s.counter}"

  @impl true
  # CmdArgType: VOID=0, LONG=3, STRING=8. State/Status/Init are added by the server.
  def commands(_s) do
    [
      %{cmd_name: "Echo", level: :OPERATOR, in_type: 8, out_type: 8,
        in_type_desc: "Any string", out_type_desc: "The same string"},
      %{cmd_name: "Increment", level: :OPERATOR, in_type: 0, out_type: 3,
        in_type_desc: "none", out_type_desc: "Incremented counter"}
    ]
  end

  @impl true
  # A read-only scalar that changes every read, so a poller emits change events.
  def attributes(_s) do
    [%{name: "reading", data_type: :dev_double, data_format: :SCALAR, writable: :READ}]
  end

  @impl true
  def read_attribute("reading", _s) do
    {:ok, :math.sin(System.monotonic_time(:millisecond) / 1000.0)}
  end

  @impl true
  def command_inout("Echo", argin, s), do: {:ok, argin, s}

  def command_inout("Increment", _argin, s) do
    s = %{s | counter: s.counter + 1}
    {:ok, {:dev_long, s.counter}, s}
  end
end

# ---- env ------------------------------------------------------------------

name = System.get_env("DEV_NAME", "sys/elixir/1")
object_key = System.get_env("OBJECT_KEY", "elixir/dev")
bind_ip = System.get_env("BIND_IP", "0.0.0.0")
port = String.to_integer(System.get_env("PORT", "0"))
advertise_host = System.get_env("ADVERTISE_HOST", "127.0.0.1")
ior_file = System.get_env("IOR_FILE")
tango_host = System.get_env("TANGO_HOST")
server_id = "ElixirServer/test"
class = "ElixirDevice"

{:ok, ip} = :inet.parse_address(String.to_charlist(bind_ip))

# ---- TANGO_TRACE: a telemetry handler over the dispatch span (B5) ----------

if System.get_env("TANGO_TRACE") do
  :telemetry.attach(
    "tango-trace",
    [:tango, :dispatch, :stop],
    fn _event, %{duration: dur}, %{op: op, target: target, status: status}, _cfg ->
      ms = System.convert_time_unit(dur, :native, :microsecond) / 1000.0
      IO.puts(:stderr, "[trace] #{target} #{op} -> #{status} (#{Float.round(ms, 3)} ms)")
    end,
    nil
  )
end

# ---- boot the phase-08 server tree ----------------------------------------

{:ok, sup} =
  Tango.Server.start_link(
    devices: [
      [
        device: Demo,
        device_args: [name: name],
        object_key: object_key,
        class: class,
        polled_attr: [%{name: "reading", period_ms: 1000}]
      ]
    ],
    server: server_id,
    ip: ip,
    port: port,
    tango_host: tango_host
  )

actual_port = Tango.Server.port(sup)
ior = Tango.Server.ior(sup, host: advertise_host)
admin_ior = "IDL:Tango/Device_5:1.0" |> Tango.IOR.build(advertise_host, actual_port, "dserver") |> Tango.IOR.encode()

IO.puts("== Elixir Tango Server (phase 08, BEAM-me-up) ==")
IO.puts("name        : #{name}")
IO.puts("listening   : #{bind_ip}:#{actual_port}")
IO.puts("object_key  : #{object_key}")
IO.puts("advertised  : #{advertise_host}:#{actual_port}")
IO.puts("IOR         : #{ior}")

if ior_file do
  File.write!(ior_file, ior)
  IO.puts("wrote IOR   : #{ior_file}")
end

# ---- optional DB registration (writes to the Database) --------------------

if tango_host do
  result =
    with {:ok, db} <- Tango.Db.connect(tango_host: tango_host) do
      try do
        registrations = [
          {name, ior},
          {"dserver/" <> server_id, admin_ior}
        ]

        Enum.reduce_while(registrations, :ok, fn {dev, dev_ior}, _ ->
          with :ok <- Tango.Db.add_device(db, server_id, dev, class),
               :ok <- Tango.Db.export_device(db, dev, dev_ior, advertise_host, "0", "5") do
            {:cont, :ok}
          else
            err -> {:halt, err}
          end
        end)
      after
        Tango.Db.close(db)
      end
    end

  IO.puts("register    : #{inspect(result)} (in DB #{tango_host})")
end

# ---- optional observability dashboard (B5 sidecar) ------------------------

if dash_port = System.get_env("DASHBOARD_PORT") do
  {:ok, _} = Tango.Dashboard.start_link(ip: {0, 0, 0, 0}, port: String.to_integer(dash_port))
  IO.puts("dashboard   : http://#{advertise_host}:#{dash_port}/dashboard")
end

IO.puts("ready - Ctrl-C to stop")
Process.sleep(:infinity)
