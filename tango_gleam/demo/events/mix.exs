defmodule TangoLab.Events.MixProject do
  use Mix.Project

  def project do
    [
      app: :tango_lab_events,
      version: "0.1.0",
      elixir: "~> 1.19",
      deps: [{:chumak, "~> 1.5"}]
    ]
  end
end
