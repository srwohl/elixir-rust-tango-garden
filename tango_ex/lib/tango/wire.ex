defmodule Tango.Wire do
  @moduledoc """
  The **wire port** (phase 08, B1): codec + framing behind a narrow boundary.

  A `Tango.Wire` adapter is the only place that knows bytes. It decodes requests
  into `Tango.Op` values and encodes `Tango.Reply`/`Tango.Fault` values back into
  bytes. Everything between — `Tango.Dispatch`, the device processes — is
  codec-agnostic.

  An adapter implements either `serve/2` for a stateful session (e.g. TNP) or
  both `read/1` and `encode_reply/2` for per-request framing (e.g. GIOP/CDR).

  `read/1` is given a `recv` function — `fn n -> {:ok, bytes} | {:error, term} end`
  — so the same adapter works over any `Tango.Transport` (gen_tcp, ThousandIsland,
  in-VM) without knowing which. It returns an opaque `request_ref` that the caller
  threads back into `encode_reply/2`; the adapter uses it to correlate the reply
  (request id, byte order, whether a response is expected, which operation).
  """

  @typedoc "Reads exactly `n` bytes from the underlying stream."
  @type recv :: (non_neg_integer() -> {:ok, binary()} | {:error, term()})

  @typedoc "Opaque, adapter-private request context threaded back into encode_reply/2."
  @type request_ref :: term()

  @typedoc "The listener's identity, canonical-name resolver, and semantic dispatcher."
  @type context :: %{
          server_id: String.t(),
          resolve: (String.t() -> {:ok, binary()} | {:error, binary()}),
          dispatch: (Tango.Op.t() -> Tango.Reply.t() | Tango.Fault.t())
        }

  @doc "Serve a stateful session over the connection until it ends."
  @callback serve(Tango.Transport.conn(), context()) :: :ok | {:error, term()}

  @doc "Read and decode one request; `{:ok, ref, op}` or `{:error, reason}`."
  @callback read(recv()) :: {:ok, request_ref(), Tango.Op.t()} | {:error, term()}

  @doc """
  Encode the reply/fault for the request `ref` came from. Returns `:noreply` when
  the request was one-way (no response expected).
  """
  @callback encode_reply(request_ref(), Tango.Reply.t() | Tango.Fault.t()) ::
              iodata() | :noreply

  @optional_callbacks serve: 2, read: 1, encode_reply: 2
end
