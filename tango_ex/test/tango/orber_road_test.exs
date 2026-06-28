defmodule Tango.OrberRoadTest do
  @moduledoc """
  The "orber road": Elixir drives orber's CDR codec (via the tango_orber_cdr
  shim) and our pure-Elixir decoder reads the result. orber encodes BIG-endian;
  our plain codec is little-endian — both are valid CDR and both interoperate
  with omniORB (proven in Q2/S8). This cross-decodes orber(BE) with Tango.CDR to
  show the two roads agree on values.

  Requires orber/ic on the code path (ERL_LIBS) and the compiled shim
  (ORBER_SHIM_EBIN). Skipped automatically when not provided, so `mix test`
  still runs the plain road standalone.
  """
  use ExUnit.Case, async: false
  alias Tango.CallInfo

  setup_all do
    case System.get_env("ORBER_SHIM_EBIN") do
      nil -> :ok
      dir -> Code.append_path(dir)
    end

    if Code.ensure_loaded?(:tango_orber_cdr) and
         function_exported?(:tango_orber_cdr, :encode_call_info, 5) do
      :ok
    else
      {:skip, "orber shim not on path (set ERL_LIBS + ORBER_SHIM_EBIN)"}
    end
  end

  @sample %CallInfo{version: 1, ctr: 42, method_name: "ping", oid: "ab", call_is_except: false}

  test "orber-encoded (big-endian) ZmqCallInfo decodes via Tango.CDR to the same struct" do
    bin = :tango_orber_cdr.encode_call_info(1, 42, "ping", "ab", false)
    assert byte_size(bin) == 27
    # orber emits big-endian; decode with order :big
    assert CallInfo.decode(bin, :big) == @sample
  end

  test "both roads agree: orber(BE) and plain(LE) decode to identical values" do
    orber_be = :tango_orber_cdr.encode_call_info(7, 99, "state", "xyz", true)

    plain_le =
      CallInfo.encode(%CallInfo{
        version: 7,
        ctr: 99,
        method_name: "state",
        oid: "xyz",
        call_is_except: true
      })

    assert CallInfo.decode(orber_be, :big) == CallInfo.decode(plain_le, :little)
  end
end
