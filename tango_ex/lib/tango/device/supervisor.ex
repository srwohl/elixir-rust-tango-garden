defmodule Tango.Device.Supervisor do
  @moduledoc """
  Supervises the per-device `Tango.Device.Server` processes of one server
  instance (phase 08).

  At B0 it is a plain `Supervisor` over a fixed set of device child specs (the
  application device + the `dserver` admin device), which already buys
  crash-isolation between devices and restart-as-`Init` semantics. Runtime
  add/remove of devices (a swap to `DynamicSupervisor`) arrives with the explicit
  lifecycle work in B2.
  """
  use Supervisor

  @spec start_link([Supervisor.child_spec()]) :: Supervisor.on_start()
  def start_link(device_specs) do
    Supervisor.start_link(__MODULE__, device_specs)
  end

  @impl true
  def init(device_specs) do
    Supervisor.init(device_specs, strategy: :one_for_one)
  end
end
