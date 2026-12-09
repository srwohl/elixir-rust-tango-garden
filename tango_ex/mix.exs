defmodule Tango.MixProject do
  use Mix.Project

  def project do
    [
      app: :tango_ex,
      version: "0.1.0",
      elixir: "~> 1.17",
      start_permanent: Mix.env() == :prod,
      deps: deps()
    ]
  end

  # Run "mix help compile.app" to learn about applications.
  def application do
    [
      extra_applications: [:logger],
      mod: {Tango.Application, []}
    ]
  end

  # Run "mix help deps" to learn about dependencies.
  defp deps do
    [
      # Real acceptor pool for the {Tcp, GiopCdr} transport adapter (phase 08, B1).
      {:thousand_island, "~> 1.3"},
      # Dispatch instrumentation (phase 08, B5). Already in the tree transitively
      # via thousand_island; declared directly because the runtime emits spans.
      {:telemetry, "~> 1.0"},
      # Standard Tango event delivery; the server binds PUB sockets on demand.
      {:chumak, "~> 1.5"},
      # Observability sidecar (phase 08, B5 stage 4). The runtime never depends on
      # these — they power the *opt-in* `Tango.Dashboard` (started explicitly with
      # `Tango.Dashboard.start_link/1`); nothing here opens a port until then.
      # Bandit rides the ThousandIsland acceptor we already use for GIOP/TCP.
      {:phoenix, "~> 1.7"},
      {:phoenix_live_view, "~> 1.0"},
      {:phoenix_live_dashboard, "~> 0.8"},
      {:telemetry_metrics, "~> 1.0"},
      {:telemetry_poller, "~> 1.0"},
      {:bandit, "~> 1.5"},
      {:jason, "~> 1.4"},
      # Native opt-in: MIX_ENV=quic for this project; consumers declare quicer directly.
      {:quicer, "== 0.4.12", optional: true, runtime: false, only: :quic}
    ]
  end
end
