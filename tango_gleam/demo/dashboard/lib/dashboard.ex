defmodule TangoLab.Dashboard do
  @moduledoc false
  use Supervisor

  alias TangoLab.Dashboard.Endpoint
  import Telemetry.Metrics

  def start_link(port) do
    with {:ok, _} <- Application.ensure_all_started(:tango_lab_dashboard) do
      Supervisor.start_link(__MODULE__, port)
    end
  end

  @impl true
  def init(port) do
    Application.put_env(:tango_lab_dashboard, Endpoint,
      adapter: Bandit.PhoenixAdapter,
      url: [host: "127.0.0.1", port: port],
      http: [ip: {127, 0, 0, 1}, port: port],
      check_origin: ["http://127.0.0.1:#{port}", "http://localhost:#{port}"],
      server: true,
      secret_key_base: Base.encode64(:crypto.strong_rand_bytes(48)),
      live_view: [signing_salt: "tango_lab_live"],
      pubsub_server: TangoLab.Dashboard.PubSub
    )

    Supervisor.init(
      [{Phoenix.PubSub, name: TangoLab.Dashboard.PubSub}, Endpoint],
      strategy: :one_for_one
    )
  end

  def metrics do
    [
      last_value("vm.memory.total", unit: {:byte, :megabyte}),
      last_value("vm.memory.processes_used", unit: {:byte, :megabyte}),
      last_value("vm.system_counts.process_count"),
      last_value("vm.total_run_queue_lengths.total")
    ]
  end
end
