defmodule Tango.CallInfo do
  @moduledoc """
  Tango `ZmqCallInfo` — the per-event header marshalled into ZMQ event frame 2
  (and the heartbeat). IDL:

      struct ZmqCallInfo {
        long version; unsigned long ctr; string method_name;
        DevVarCharArray oid; boolean call_is_except;
      };

  `version` is `ZMQ_EVENT_PROT_VERSION` (currently 1). See S8 findings.
  """
  alias Tango.CDR

  defstruct version: 1, ctr: 0, method_name: "", oid: <<>>, call_is_except: false

  @type t :: %__MODULE__{
          version: integer(),
          ctr: non_neg_integer(),
          method_name: binary(),
          oid: binary(),
          call_is_except: boolean()
        }

  @doc "Marshal to little-endian CDR (a standalone stream, offset 0)."
  @spec encode(t()) :: binary()
  def encode(%__MODULE__{} = c) do
    <<>>
    |> CDR.enc_long(c.version)
    |> CDR.enc_ulong(c.ctr)
    |> CDR.enc_string(c.method_name)
    |> CDR.enc_octet_seq(c.oid)
    |> CDR.enc_boolean(c.call_is_except)
  end

  @doc "Unmarshal from CDR (default little-endian; pass `:big` for the event's endian flag = 0)."
  @spec decode(binary(), Tango.CDR.order()) :: t()
  def decode(bin, order \\ :little) do
    {version, o} = CDR.dec_long(bin, 0, order)
    {ctr, o} = CDR.dec_ulong(bin, o, order)
    {method, o} = CDR.dec_string(bin, o, order)
    {oid, o} = CDR.dec_octet_seq(bin, o, order)
    {is_except, _o} = CDR.dec_boolean(bin, o)

    %__MODULE__{
      version: version,
      ctr: ctr,
      method_name: method,
      oid: oid,
      call_is_except: is_except
    }
  end
end
