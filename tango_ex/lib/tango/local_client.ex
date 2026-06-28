defmodule Tango.LocalClient do
  @moduledoc """
  A minimal in-VM client for the `{Local, Term}` listener (phase 08, B1.5) — the
  BEAM-native analogue of `Tango.DeviceProxy`, but speaking the `Tango.Op` algebra
  directly instead of GIOP/CDR over a socket.

  It exists to *prove the adapter seam end to end*: a caller builds a `Tango.Op`
  struct, this sends it over `Tango.Transport.Local` framed by `Tango.Wire.Term`,
  and the very same device process that answers stock GIOP/TCP clients answers
  here — returning the `%Tango.Reply{}`/`%Tango.Fault{}` in meaning terms, no bytes
  in sight on the caller's side.

      ep = Tango.Server.local_endpoint(sup)
      {:ok, conn} = Tango.LocalClient.connect(ep)
      %Tango.Reply{payload: "sys/elixir/1"} =
        Tango.LocalClient.call(conn, %Tango.Op.GetName{target: "elixir/dev"})
      Tango.LocalClient.close(conn)
  """
  alias Tango.Wire.Term

  @doc "Open a connection to a `Local` listener endpoint (`Tango.Server.local_endpoint/1`)."
  @spec connect(pid()) :: {:ok, Tango.Transport.conn()}
  def connect(endpoint), do: Tango.Transport.Local.connect(endpoint)

  @doc "Send one operation and return its `%Tango.Reply{}`/`%Tango.Fault{}`."
  @spec call(Tango.Transport.conn(), Tango.Op.t()) :: Tango.Reply.t() | Tango.Fault.t()
  def call(conn, op) do
    :ok = conn.send.(Term.encode_request(op))
    {:ok, reply} = Term.read_reply(conn.recv)
    reply
  end

  @doc "Close the connection."
  @spec close(Tango.Transport.conn()) :: :ok
  def close(conn), do: Tango.Transport.Local.disconnect(conn)
end
