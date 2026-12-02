defmodule TangoLab.Dashboard.Endpoint do
  @moduledoc false
  use Phoenix.Endpoint, otp_app: :tango_lab_dashboard

  @session_options [
    store: :cookie,
    key: "_tango_lab_dashboard",
    signing_salt: "tango_lab",
    same_site: "Lax"
  ]

  socket("/live", Phoenix.LiveView.Socket, websocket: [connect_info: [session: @session_options]])

  plug(:fetch_query_params)
  plug(Plug.Session, @session_options)
  plug(TangoLab.Dashboard.Router)
end
