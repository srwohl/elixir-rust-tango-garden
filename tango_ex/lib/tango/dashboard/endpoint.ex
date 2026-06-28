defmodule Tango.Dashboard.Endpoint do
  @moduledoc """
  The Phoenix endpoint backing the opt-in `Tango.Dashboard` (B5). Runtime config
  (port, secret, pubsub) is injected by `Tango.Dashboard` before this starts; on
  Bandit, which rides the same ThousandIsland acceptor the GIOP/TCP stack uses.
  """
  use Phoenix.Endpoint, otp_app: :tango_ex

  @session_options [
    store: :cookie,
    key: "_tango_dashboard_key",
    signing_salt: "tango_dashboard",
    same_site: "Lax"
  ]

  socket "/live", Phoenix.LiveView.Socket,
    websocket: [connect_info: [session: @session_options]]

  plug Plug.Session, @session_options
  plug Tango.Dashboard.Router
end
