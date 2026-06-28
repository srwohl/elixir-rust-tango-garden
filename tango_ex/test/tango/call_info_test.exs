defmodule Tango.CallInfoTest do
  use ExUnit.Case, async: true
  alias Tango.CallInfo

  # Golden bytes produced by REAL omniORB (interop/zmq/cdr_ref) for
  # ZmqCallInfo{version=1, ctr=42, method_name="ping", oid="ab", call_is_except=false}.
  # NOTE: bytes 17..19 are alignment padding that omniORB leaves uninitialised
  # ("d01f47"); the decoder skips them. Our encoder zero-fills padding.
  @omni_ref Base.decode16!("010000002A0000000500000070696E6700D01F4702000000616200", case: :mixed)
  @ours_zero Base.decode16!("010000002A0000000500000070696E670000000002000000616200",
               case: :mixed
             )

  @sample %CallInfo{version: 1, ctr: 42, method_name: "ping", oid: "ab", call_is_except: false}

  test "plain encode matches omniORB on every meaningful byte (padding zero-filled)" do
    assert CallInfo.encode(@sample) == @ours_zero
    # differs from omniORB only in the 3 padding bytes at offset 17..19
    enc = CallInfo.encode(@sample)
    assert byte_size(enc) == byte_size(@omni_ref)

    diffs =
      for i <- 0..(byte_size(enc) - 1),
          :binary.at(enc, i) != :binary.at(@omni_ref, i),
          do: i

    assert diffs == [17, 18, 19]
  end

  test "plain decode of omniORB bytes (garbage padding) recovers all fields" do
    assert CallInfo.decode(@omni_ref) == @sample
  end

  test "round-trips through our own encoding" do
    assert @sample |> CallInfo.encode() |> CallInfo.decode() == @sample
  end

  test "big-endian decode path" do
    # build a big-endian ZmqCallInfo by hand and decode with order = :big.
    # method "hi" -> CDR string length 3 ("hi" + NUL); 1 pad byte aligns the
    # oid length (ulong) back to a 4-byte boundary.
    be =
      <<1::big-signed-32, 7::big-unsigned-32, 3::big-unsigned-32, "hi", 0, 0::8,
        1::big-unsigned-32, "x", 1>>

    got = CallInfo.decode(be, :big)
    assert got.version == 1
    assert got.ctr == 7
    assert got.method_name == "hi"
    assert got.oid == "x"
    assert got.call_is_except == true
  end
end
