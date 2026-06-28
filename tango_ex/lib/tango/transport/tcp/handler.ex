defmodule Tango.Transport.Tcp.Handler do
  @moduledoc """
  The per-connection `ThousandIsland.Handler` for `Tango.Transport.Tcp` (phase 08,
  B1). Deliberately generic: it adapts the ThousandIsland socket into the
  `Tango.Transport` `conn` byte-handle and hands it to the injected `serve`
  function. It knows nothing about GIOP, CDR, or Tango operations — that lives
  entirely in the `Tango.Wire` adapter and `Tango.Dispatch` reached through
  `serve`, which is what makes the transport swappable.
  """
  use ThousandIsland.Handler

  @impl ThousandIsland.Handler
  def handle_connection(socket, serve) do
    conn = %{
      recv: fn
        0 -> {:ok, <<>>}
        n -> ThousandIsland.Socket.recv(socket, n)
      end,
      send: fn data -> ThousandIsland.Socket.send(socket, data) end
    }

    serve.(conn)
    {:close, serve}
  end
end
