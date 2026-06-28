defmodule Tango.Wire do
  @moduledoc """
  The **wire port** (phase 08, B1): codec + framing behind a narrow boundary.

  A `Tango.Wire` adapter is the only place that knows bytes. It reads one framed
  request off a byte stream and decodes it into a `Tango.Op` (transport-neutral
  meaning), and it encodes a `Tango.Reply`/`Tango.Fault` back into bytes for the
  operation it answered. Everything between — `Tango.Dispatch`, the device
  processes — is codec-agnostic.

  Adapters: `Tango.Wire.GiopCdr` (the classic GIOP/CDR stack, wrapping the
  validated `Tango.CDR`/`Tango.GIOP` codecs); later `Grpc`, `Term` (ETF).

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

  @doc "Read and decode one request; `{:ok, ref, op}` or `{:error, reason}`."
  @callback read(recv()) :: {:ok, request_ref(), Tango.Op.t()} | {:error, term()}

  @doc """
  Encode the reply/fault for the request `ref` came from. Returns `:noreply` when
  the request was one-way (no response expected).
  """
  @callback encode_reply(request_ref(), Tango.Reply.t() | Tango.Fault.t()) ::
              iodata() | :noreply
end
