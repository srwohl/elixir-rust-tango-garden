defmodule Tango.CDRArrayTest do
  use ExUnit.Case, async: true
  alias Tango.CDR

  # omniORB golden (interop/zmq/cdr_ref_arr) for DevVarDoubleArray{1.5,-2.0,3.25}.
  # length(3) + 4 alignment-pad bytes (uninitialised in omniORB) + three 8-byte
  # doubles. Our encoder zero-fills the pad, so they differ only at offset 4.
  @omni Base.decode16!("0300000005000000000000000000F83F00000000000000C00000000000000A40",
          case: :mixed
        )
  @vals [1.5, -2.0, 3.25]

  test "plain encode of DevVarDoubleArray matches omniORB except the pad byte" do
    enc = CDR.enc_double_seq(<<>>, @vals)
    assert byte_size(enc) == byte_size(@omni)

    diffs =
      for i <- 0..(byte_size(enc) - 1),
          :binary.at(enc, i) != :binary.at(@omni, i),
          do: i

    # offset 4 is the only differing pad byte (omniORB 0x05 vs our 0x00)
    assert diffs == [4]
  end

  test "plain decode of omniORB DevVarDoubleArray recovers the values" do
    assert {vals, off} = CDR.dec_double_seq(@omni, 0)
    assert vals == @vals
    assert off == byte_size(@omni)
  end

  test "round-trips and handles the empty sequence" do
    assert {@vals, _} = CDR.dec_double_seq(CDR.enc_double_seq(<<>>, @vals), 0)
    assert {[], _} = CDR.dec_double_seq(CDR.enc_double_seq(<<>>, []), 0)
  end

  test "big-endian DevVarDoubleArray decode" do
    be = <<2::big-unsigned-32, 0::32, 1.0::big-float-64, 2.5::big-float-64>>
    assert {[1.0, 2.5], _} = CDR.dec_double_seq(be, 0, :big)
  end
end
