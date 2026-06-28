defmodule Tango.Transport.Tcp do
  @moduledoc """
  The TCP transport adapter (phase 08, B1), implemented on `ThousandIsland` — a
  real, supervised acceptor pool. This is what retires the legacy server's
  hand-rolled `accept_loop`: no `controlling_process` race (ThousandIsland owns
  the accept/handoff), one supervised process per connection, and graceful drain
  on shutdown.

  It is wire-agnostic: each connection is handed to the injected `serve` function
  (see `Tango.Transport`) via `Tango.Transport.Tcp.Handler`, so the same acceptor
  serves GIOP/CDR today and any other `Tango.Wire` codec unchanged.
  """
  @behaviour Tango.Transport

  @impl true
  def start_link(opts) do
    serve = Keyword.fetch!(opts, :serve)

    ThousandIsland.start_link(
      port: Keyword.get(opts, :port, 0),
      transport_options: [ip: Keyword.get(opts, :ip, {127, 0, 0, 1})],
      handler_module: Tango.Transport.Tcp.Handler,
      handler_options: serve
    )
  end

  @impl true
  def endpoint(pid) do
    {:ok, {ip, port}} = ThousandIsland.listener_info(pid)
    %{ip: ip, port: port}
  end

  @impl true
  def stop(pid), do: ThousandIsland.stop(pid)
end
