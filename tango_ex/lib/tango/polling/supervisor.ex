defmodule Tango.Polling.Supervisor do
  @moduledoc """
  DynamicSupervisor of `Tango.Attr.Poller` processes for one server instance
  (phase 08, B3) — the BEAM analogue of cppTango's polling-thread pool. Pollers are
  started/stopped at runtime by the admin device's `AddObjPolling` / `RemObjPolling`
  commands and at boot from the `Tango.Polling.Source` (see `Tango.Polling`).
  """
  use DynamicSupervisor

  @spec start_link(keyword()) :: Supervisor.on_start()
  def start_link(opts) do
    DynamicSupervisor.start_link(__MODULE__, :ok, name: Keyword.fetch!(opts, :name))
  end

  @impl true
  def init(:ok), do: DynamicSupervisor.init(strategy: :one_for_one)
end
