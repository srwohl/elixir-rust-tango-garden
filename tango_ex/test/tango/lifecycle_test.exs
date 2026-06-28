defmodule Tango.LifecycleTest do
  @moduledoc """
  B5 acceptance: lifecycle + observability on the phase-08 tree —

    * `:telemetry` spans on the single `Tango.Dispatch` funnel,
    * `use Tango.Device` ergonomics (overridable defaults + `introspection`),
    * explicit `Init` as an *in-place* re-init (fresh `init/1`, same pid).

  See `docs/08-beam-me-up.md`.
  """
  use ExUnit.Case, async: true

  alias Tango.DeviceProxy

  @doc false
  # A remote-capturable telemetry handler (avoids the local-function penalty), so
  # the span lands in the test process only for the device under test.
  def relay_dispatch_stop(_event, meas, meta, %{pid: pid, target: target}) do
    if meta.target == target, do: send(pid, {:dispatch_stop, meas, meta})
    :ok
  end

  # A minimal device: only the three required callbacks. Everything else comes
  # from `use Tango.Device`'s overridable defaults.
  defmodule Minimal do
    use Tango.Device

    @impl true
    def init(opts), do: %{name: Keyword.get(opts, :name, "test/min/1")}
    @impl true
    def name(s), do: s.name
    @impl true
    def dev_state(_s), do: :ON
  end

  defmodule MinimalDynamic do
    use Tango.Device, introspection: :dynamic

    @impl true
    def init(_opts), do: %{}
    @impl true
    def name(_s), do: "test/min/2"
    @impl true
    def dev_state(_s), do: :ON
  end

  # A device with a memorized, writable attribute so an `Init` reset is observable
  # from a client: write a new level, then `Init`, then read the seeded level back.
  defmodule Counter do
    use Tango.Device

    @impl true
    def init(opts), do: %{name: Keyword.fetch!(opts, :name), level: 0}
    @impl true
    def name(s), do: s.name
    @impl true
    def dev_state(_s), do: :ON

    @impl true
    def attributes(_s),
      do: [%{name: "level", data_type: :dev_long, data_format: :SCALAR, writable: :READ_WRITE}]

    @impl true
    def read_attribute("level", s), do: {:ok, s.level}

    @impl true
    def write_attribute("level", v, s), do: {:ok, %{s | level: v}}
  end

  describe "use Tango.Device defaults" do
    test "a minimal device gets the conventional overridable defaults" do
      s = Minimal.init([])

      assert Minimal.status(s) == "The device is in ON state."
      assert Minimal.commands(s) == []
      assert Minimal.attributes(s) == []

      assert {:error, %Tango.DevFailed{errors: [%{reason: "API_CommandNotFound"}]}, ^s} =
               Minimal.command_inout("Nope", nil, s)

      assert {:error, %Tango.DevFailed{errors: [%{reason: "API_AttrNotFound"}]}} =
               Minimal.read_attribute("nope", s)

      assert {:error, %Tango.DevFailed{errors: [%{reason: "API_AttrNotFound"}]}, ^s} =
               Minimal.write_attribute("nope", 1, s)
    end

    test "introspection mode defaults to :static and can be made :dynamic" do
      assert Tango.Device.introspection_mode(Minimal) == :static
      assert Tango.Device.introspection_mode(MinimalDynamic) == :dynamic
      # A plain @behaviour device (no macro) is treated as :dynamic.
      assert Tango.Device.introspection_mode(Tango.LifecycleTest) == :dynamic
    end
  end

  describe ":telemetry on dispatch" do
    test "every dispatch emits a [:tango, :dispatch, :stop] span with status + duration" do
      {:ok, sup} =
        Tango.Server.start_link(
          device: Minimal,
          device_args: [name: "test/min/1"],
          object_key: "b5tel/dev",
          admin: false
        )

      port = Tango.Server.port(sup)
      {:ok, dev} = DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/b5tel/dev")

      test_pid = self()
      handler = {__MODULE__, make_ref()}

      :telemetry.attach(
        handler,
        [:tango, :dispatch, :stop],
        &__MODULE__.relay_dispatch_stop/4,
        %{pid: test_pid, target: "b5tel/dev"}
      )

      on_exit(fn -> :telemetry.detach(handler) end)

      assert :ok = DeviceProxy.ping(dev)

      assert_receive {:dispatch_stop, meas, meta}, 1_000
      assert meta.op == "Ping"
      assert meta.status == :ok
      assert is_integer(meas.duration)
    end
  end

  describe "explicit Init = in-place re-init" do
    setup do
      {:ok, sup} =
        Tango.Server.start_link(
          device: Counter,
          device_args: [name: "test/ctr/1"],
          object_key: "b5init/dev",
          admin: false
        )

      port = Tango.Server.port(sup)
      {:ok, dev} = DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/b5init/dev")
      {:ok, sup: sup, dev: dev}
    end

    test "Init resets state to a fresh init/1 while keeping the same pid", %{sup: sup, dev: dev} do
      assert {:ok, 0} = DeviceProxy.read_attribute(dev, "level")
      assert :ok = DeviceProxy.write_attribute(dev, "level", {:dev_long, 5})
      assert {:ok, 5} = DeviceProxy.read_attribute(dev, "level")

      pid_before = device_pid(sup, "b5init/dev")
      assert {:ok, _} = DeviceProxy.command_inout(dev, "Init", nil)
      pid_after = device_pid(sup, "b5init/dev")

      # In-place: same process (no supervised restart), but state is fresh.
      assert is_pid(pid_after) and pid_after == pid_before
      assert {:ok, 0} = DeviceProxy.read_attribute(dev, "level")
    end
  end

  defp device_pid(sup, object_key) do
    with {_, dsup, _, _} <-
           sup |> Supervisor.which_children() |> List.keyfind(Tango.Device.Supervisor, 0),
         {_, pid, _, _} when is_pid(pid) <-
           dsup
           |> Supervisor.which_children()
           |> List.keyfind({Tango.Device.Server, object_key}, 0) do
      pid
    else
      _ -> nil
    end
  end
end
