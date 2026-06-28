defmodule Tango.MultiDeviceTest do
  @moduledoc """
  B2 acceptance: one `Tango.Server` instance hosts several application devices as
  independent, concurrent, crash-isolated `Tango.Device.Server` processes
  (BY_DEVICE), and a supervised restart is the `Init` semantics (state resets to a
  fresh `init/1`).
  """
  use ExUnit.Case, async: true

  defmodule Demo do
    @behaviour Tango.Device

    @impl true
    def init(opts),
      do: %{name: Keyword.fetch!(opts, :name), state: Keyword.get(opts, :state, :ON), counter: 0}

    @impl true
    def name(s), do: s.name

    @impl true
    def dev_state(s), do: s.state

    @impl true
    def status(s), do: "#{s.name} is #{s.state}"

    @impl true
    def command_inout("Increment", _argin, s) do
      s = %{s | counter: s.counter + 1}
      {:ok, {:dev_long, s.counter}, s}
    end

    def command_inout(cmd, _argin, s) do
      {:error,
       Tango.DevFailed.new([
         %Tango.DevError{reason: "API_CommandNotFound", severity: :ERR, desc: cmd, origin: "Demo"}
       ]), s}
    end
  end

  setup do
    {:ok, sup} =
      Tango.Server.start_link(
        devices: [
          [device: Demo, device_args: [name: "test/a/1", state: :ON], object_key: "a/dev"],
          [device: Demo, device_args: [name: "test/b/1", state: :RUNNING], object_key: "b/dev"]
        ]
      )

    port = Tango.Server.port(sup)
    {:ok, a} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/a/dev")
    {:ok, b} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/b/dev")
    {:ok, sup: sup, port: port, a: a, b: b}
  end

  test "hosts multiple application devices as independent processes", %{a: a, b: b, port: port} do
    assert {:ok, "test/a/1"} = Tango.DeviceProxy.name(a)
    assert {:ok, "test/b/1"} = Tango.DeviceProxy.name(b)
    assert {:ok, :ON} = Tango.DeviceProxy.state(a)
    assert {:ok, :RUNNING} = Tango.DeviceProxy.state(b)

    # The two devices are distinct processes with independent state.
    assert {:ok, 1} = Tango.DeviceProxy.command_inout(a, "Increment", nil)
    assert {:ok, 1} = Tango.DeviceProxy.command_inout(b, "Increment", nil)
    assert {:ok, 2} = Tango.DeviceProxy.command_inout(a, "Increment", nil)

    # The admin device reports both from the live Registry.
    {:ok, adm} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/dserver")
    assert {:ok, %{value: names}} = Tango.DeviceProxy.command_inout(adm, "QueryDevice", nil)
    assert names == ["test/a/1", "test/b/1"]
  end

  test "a device crash is isolated and restarts as Init", %{sup: sup, port: port, a: a, b: b} do
    assert {:ok, 1} = Tango.DeviceProxy.command_inout(a, "Increment", nil)

    pid = device_pid(sup, "a/dev")
    Process.exit(pid, :kill)

    # b is untouched while a's process is down/restarting.
    assert {:ok, "test/b/1"} = Tango.DeviceProxy.name(b)
    assert {:ok, :RUNNING} = Tango.DeviceProxy.state(b)

    # a is restarted to a fresh init/1: the counter is back to 0, so Increment
    # returns 1 again (restart = Init).
    new_pid = wait_for_restart(sup, "a/dev", pid)
    assert new_pid != pid

    {:ok, a2} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/a/dev")
    assert {:ok, 1} = Tango.DeviceProxy.command_inout(a2, "Increment", nil)
  end

  # The live pid of a device's Tango.Device.Server, dug out of the supervision tree.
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

  defp wait_for_restart(sup, object_key, old_pid, tries \\ 50) do
    case device_pid(sup, object_key) do
      pid when is_pid(pid) and pid != old_pid ->
        pid

      _ when tries > 0 ->
        Process.sleep(20)
        wait_for_restart(sup, object_key, old_pid, tries - 1)

      _ ->
        flunk("device #{object_key} did not restart")
    end
  end
end
