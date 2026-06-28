defmodule Tango.Wire.Term do
  @moduledoc """
  The in-VM wire adapter (phase 08, B1.5): Erlang Term Format over a 4-byte
  length prefix. Implements `Tango.Wire`.

  This is the cheapest possible *proof that the adapter boundary is real*. Because
  the `Tango.Op`/`Tango.Reply`/`Tango.Fault` algebra is already the wire-neutral
  meaning representation (decoded values, no CDR), a second codec is almost
  nothing: `read/1` reads one framed ETF message and `binary_to_term`s it straight
  back into the `%Tango.Op{}` struct; `encode_reply/2` `term_to_binary`s the
  `%Reply{}`/`%Fault{}`. No version dispatch, no marshalling — the same device
  processes are served over this codec without knowing it exists, which is the
  whole point of the `Tango.Wire` port.

  Pair it with `Tango.Transport.Local` for a `{Local, Term}` listener; the client
  side is `Tango.LocalClient`, which uses `encode_request/1` + `read_reply/1` here.

  ## Framing

      <<len::32-big, payload::binary-size(len)>>

  where `payload = :erlang.term_to_binary(term)`. `binary_to_term/2` is called with
  `[:safe]`: the in-VM peers are trusted, but a corrupt frame becomes a contained
  `{:error, :bad_term}` (the connection drops) rather than a decode crash.
  """
  @behaviour Tango.Wire

  # ---- server side (the Tango.Wire behaviour) ----------------------------

  @impl true
  def read(recv) do
    case read_frame(recv) do
      {:ok, %{__struct__: _} = op} -> {:ok, :term, op}
      {:ok, _other} -> {:error, :not_an_op}
      {:error, reason} -> {:error, reason}
    end
  end

  @impl true
  def encode_reply(_ref, reply), do: frame(reply)

  # ---- client side (used by Tango.LocalClient) ---------------------------

  @doc "Frame a `%Tango.Op{}` for the wire."
  @spec encode_request(Tango.Op.t()) :: iodata()
  def encode_request(op), do: frame(op)

  @doc "Read and decode one framed reply: `{:ok, %Reply{} | %Fault{}}` or `{:error, reason}`."
  @spec read_reply(Tango.Wire.recv()) ::
          {:ok, Tango.Reply.t() | Tango.Fault.t()} | {:error, term()}
  def read_reply(recv), do: read_frame(recv)

  # ---- framing -----------------------------------------------------------

  defp frame(term) do
    bin = :erlang.term_to_binary(term)
    [<<byte_size(bin)::32>>, bin]
  end

  defp read_frame(recv) do
    with {:ok, <<len::32>>} <- recv.(4),
         {:ok, bin} <- recv.(len) do
      try do
        {:ok, :erlang.binary_to_term(bin, [:safe])}
      rescue
        ArgumentError -> {:error, :bad_term}
      end
    end
  end
end
