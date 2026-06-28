defmodule Tango.Application do
  @moduledoc """
  The `:tango_ex` OTP application (phase 08, B5).

  The runtime proper is started per instance via `Tango.Server.start_link/1`; this
  application owns only process-global, instance-spanning concerns. Today that is
  the `Tango.Instances` registry — a `:duplicate`-key `Registry` every running
  `Tango.Server` joins at boot, so observability (`Tango.Observe` and the opt-in
  `Tango.Dashboard`) can enumerate the live server instances without being handed
  each one. It starts no listeners and binds no port, so it is inert until a
  server (or the dashboard) is started.
  """
  use Application

  @impl true
  def start(_type, _args) do
    children = [
      {Registry, keys: :duplicate, name: Tango.Instances}
    ]

    Supervisor.start_link(children, strategy: :one_for_one, name: Tango.Supervisor)
  end
end
