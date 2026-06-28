defmodule Tango.Dashboard do
  @moduledoc """
  The opt-in observability sidecar (phase 08, B5 stage 4).

  `start_link/1` boots a small supervised tree — a `Phoenix.PubSub` and a
  `Phoenix.Endpoint` serving `Phoenix.LiveDashboard` (on Bandit, which rides the
  same ThousandIsland acceptor as the GIOP/TCP stack) — with a custom
  **Tango Devices** page fed by `Tango.Observe` and the dispatch-span metrics in
  `Tango.Dashboard.Telemetry`. It is **not** part of any `Tango.Server` tree and
  binds no port until you start it explicitly, so the wire-neutral runtime never
  depends on a web framework:

      {:ok, _} = Tango.Dashboard.start_link(port: 4040)
      # browse http://127.0.0.1:4040/dashboard

  Options: `:port` (default `4040`), `:ip` (default `{127, 0, 0, 1}`),
  `:secret_key_base` (default: a random per-boot secret), `:name`.
  """
  use Supervisor

  @default_port 4040

  @spec start_link(keyword()) :: Supervisor.on_start()
  def start_link(opts \\ []) do
    Supervisor.start_link(__MODULE__, opts, name: Keyword.get(opts, :name, __MODULE__))
  end

  @impl true
  def init(opts) do
    Application.put_env(:tango_ex, Tango.Dashboard.Endpoint,
      url: [host: "localhost"],
      # Bandit rides the same ThousandIsland acceptor as the GIOP/TCP stack.
      adapter: Bandit.PhoenixAdapter,
      http: [ip: Keyword.get(opts, :ip, {127, 0, 0, 1}), port: Keyword.get(opts, :port, @default_port)],
      server: true,
      secret_key_base: Keyword.get(opts, :secret_key_base, random_secret()),
      live_view: [signing_salt: "tango_dashboard_lv"],
      pubsub_server: Tango.Dashboard.PubSub,
      check_origin: false
    )

    children = [
      {Phoenix.PubSub, name: Tango.Dashboard.PubSub},
      Tango.Dashboard.Endpoint
    ]

    Supervisor.init(children, strategy: :one_for_one)
  end

  defp random_secret do
    :crypto.strong_rand_bytes(48) |> Base.encode64() |> binary_part(0, 64)
  end
end
