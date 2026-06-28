defmodule Tango.Dashboard.Router do
  @moduledoc """
  Routes for the opt-in `Tango.Dashboard` (B5): the standard LiveDashboard pages
  (Processes, Ports, ETS, Metrics) plus a custom **Tango Devices** page driven by
  `Tango.Observe`.
  """
  use Phoenix.Router
  import Plug.Conn
  import Phoenix.Controller
  import Phoenix.LiveDashboard.Router

  pipeline :browser do
    plug(:accepts, ["html"])
    plug(:fetch_session)
    # protect_from_forgery establishes the CSRF token in the session; without it
    # the LiveView socket connect fails the token check and reconnects in a loop.
    plug(:protect_from_forgery)
    plug(:put_secure_browser_headers)
  end

  scope "/" do
    pipe_through(:browser)

    live_dashboard("/dashboard",
      metrics: Tango.Dashboard.Telemetry,
      additional_pages: [
        tango: Tango.Dashboard.TangoPage
      ]
    )
  end
end
