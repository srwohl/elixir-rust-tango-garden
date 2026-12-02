defmodule TangoLab.Dashboard.MixProject do
  use Mix.Project

  def project do
    [
      app: :tango_lab_dashboard,
      version: "0.1.0",
      elixir: "~> 1.19",
      deps: [
        {:bandit, "~> 1.12"},
        {:jason, "~> 1.4"},
        {:phoenix, "~> 1.8"},
        {:phoenix_live_dashboard, "~> 0.8.7"},
        {:phoenix_live_view, "~> 1.2"},
        {:telemetry_metrics, "~> 1.1"},
        {:telemetry_poller, "~> 1.3"}
      ]
    ]
  end

  def application, do: [extra_applications: [:logger]]
end
