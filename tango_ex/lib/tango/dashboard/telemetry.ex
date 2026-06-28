defmodule Tango.Dashboard.Telemetry do
  @moduledoc """
  `Telemetry.Metrics` definitions over the runtime's dispatch spans (B5), fed to
  the LiveDashboard *Metrics* page. Everything derives from the single
  `[:tango, :dispatch, :stop]` span `Tango.Dispatch` emits — throughput and
  per-operation latency, broken down by op and outcome — plus the explicit-`Init`
  counter. No coupling to the codecs or transports.
  """
  import Telemetry.Metrics

  @spec metrics() :: [Telemetry.Metrics.t()]
  def metrics do
    [
      counter("tango.dispatch.stop.duration",
        tags: [:op, :status],
        description: "Dispatched operations, by op and outcome"
      ),
      summary("tango.dispatch.stop.duration",
        unit: {:native, :millisecond},
        tags: [:op],
        description: "Dispatch latency by op"
      ),
      counter("tango.device.reinit.system_time",
        description: "Explicit Init re-inits"
      )
    ]
  end
end
