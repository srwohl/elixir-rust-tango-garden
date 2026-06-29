defmodule Tango.CDR.InterpDiffTest do
  @moduledoc """
  Differential proof that the IR-driven encoder (`Tango.CDR.Interp`) produces
  byte-identical CDR to the hand-written, omniORB-validated `Tango.CDR`.

  `Tango.CDR` is the known-good oracle (validated vs omniORB in S1). For each
  case below we feed the *same logical value* through both roads — in each
  road's own value shape — and assert the bytes match. Green here means the IR
  carries enough to reconstruct the wire format with no hand-holding; a mismatch
  localizes either an IR gap or an interpreter rule bug.
  """
  use ExUnit.Case, async: true

  alias Tango.CDR
  alias Tango.CDR.Interp

  # bare IR nodes (no need to round-trip through a generated module for scalars)
  defp prim(name), do: %{"kind" => "primitive", "name" => name}
  defp seq(el), do: %{"kind" => "sequence", "element" => el, "idl_bound" => nil, "profile_bound" => nil}
  defp str, do: %{"kind" => "string", "idl_bound" => nil, "profile_bound" => nil}

  describe "scalars (alignment is positional — byte_size of acc)" do
    cases = [
      {"long", :enc_long, 0x0BAD_BEEF |> Bitwise.band(0x7FFFFFFF)},
      {"ulong", :enc_ulong, 4_000_000_000},
      {"short", :enc_short, -12345},
      {"ushort", :enc_ushort, 54321},
      {"octet", :enc_octet, 200},
      {"boolean", :enc_boolean, true},
      {"longlong", :enc_longlong, -1_000_000_000_000},
      {"ulonglong", :enc_ulonglong, 18_000_000_000_000_000_000},
      {"float", :enc_float, 3.5},
      {"double", :enc_double, 1.7976931348623157e308}
    ]

    for {name, fun, val} <- cases do
      test "#{name} matches Tango.CDR.#{fun}" do
        oracle = apply(CDR, unquote(fun), [<<>>, unquote(Macro.escape(val))])
        assert Interp.encode(prim(unquote(name)), unquote(Macro.escape(val))) == oracle
      end

      # Encode after a 1-byte prefix to exercise padding for the aligned types.
      test "#{name} matches with a 1-byte prefix (padding)" do
        oracle = apply(CDR, unquote(fun), [<<7>>, unquote(Macro.escape(val))])
        assert Interp.encode(prim(unquote(name)), unquote(Macro.escape(val)), <<7>>) == oracle
      end
    end
  end

  test "string matches Tango.CDR.enc_string" do
    s = "Tango/sys/tg_test/1"
    assert Interp.encode(str(), s) == CDR.enc_string(<<>>, s)
    assert Interp.encode(str(), s, <<7>>) == CDR.enc_string(<<7>>, s)
  end

  describe "sequences" do
    test "sequence<long> matches enc_long_seq" do
      v = [1, -2, 3, 1_000_000]
      assert Interp.encode(seq(prim("long")), v) == CDR.enc_long_seq(<<>>, v)
    end

    test "sequence<double> matches enc_double_seq (8-byte element alignment)" do
      v = [1.0, 2.5, -3.25]
      assert Interp.encode(seq(prim("double")), v) == CDR.enc_double_seq(<<>>, v)
      # after a 1-byte prefix: length ulong pads to 4, doubles pad to 8.
      assert Interp.encode(seq(prim("double")), v, <<7>>) == CDR.enc_double_seq(<<7>>, v)
    end

    test "sequence<string> matches enc_string_seq" do
      v = ["a", "bb", "ccc"]
      assert Interp.encode(seq(str()), v) == CDR.enc_string_seq(<<>>, v)
    end

    test "sequence<octet> matches enc_octet_seq (binary and list forms)" do
      assert Interp.encode(seq(prim("octet")), <<1, 2, 3>>) == CDR.enc_octet_seq(<<>>, <<1, 2, 3>>)
      assert Interp.encode(seq(prim("octet")), [1, 2, 3]) == CDR.enc_octet_seq(<<>>, [1, 2, 3])
    end
  end

  describe "structs / unions from real IR (Tango.IR.from_module)" do
    test "DevError struct matches enc_dev_error" do
      ir = Tango.IR.from_module("DevError")

      oracle =
        CDR.enc_dev_error(<<>>, %Tango.DevError{
          reason: "API_Bad",
          severity: :ERR,
          desc: "something failed",
          origin: "Device::do()"
        })

      value = %{
        "reason" => "API_Bad",
        # enum by name; the interpreter resolves ErrSeverity ERR -> 1
        "severity" => "ERR",
        "desc" => "something failed",
        "origin" => "Device::do()"
      }

      assert Interp.encode(ir, value) == oracle
    end

    test "AttrValUnion ATT_LONG matches enc_attr_val_union" do
      ir = Tango.IR.from_module("AttrValUnion")
      oracle = CDR.enc_attr_val_union(<<>>, {:ATT_LONG, [10, 20, 30]})
      assert Interp.encode(ir, {"ATT_LONG", [10, 20, 30]}) == oracle
    end

    test "AttrValUnion ATT_DOUBLE matches (8-byte element alignment in union)" do
      ir = Tango.IR.from_module("AttrValUnion")
      oracle = CDR.enc_attr_val_union(<<>>, {:ATT_DOUBLE, [1.5, 2.5]})
      assert Interp.encode(ir, {"ATT_DOUBLE", [1.5, 2.5]}) == oracle
    end

    test "AttributeValue_5 (the hard case: union + enum + nested struct + seq)" do
      ir = Tango.IR.from_module("AttributeValue_5")

      logical = %{
        value: {:ATT_LONG, [1, 2, 3]},
        quality: :ATTR_VALID,
        data_format: :SPECTRUM,
        data_type: 3,
        time: %{tv_sec: 10, tv_usec: 20, tv_nsec: 30},
        name: "an_attr",
        r_dim: %{dim_x: 3, dim_y: 0},
        w_dim: %{dim_x: 0, dim_y: 0},
        err_list: []
      }

      oracle = CDR.enc_attribute_value_5(<<>>, logical)

      value = %{
        "value" => {"ATT_LONG", [1, 2, 3]},
        "quality" => "ATTR_VALID",
        "data_format" => "SPECTRUM",
        "data_type" => 3,
        "time" => %{"tv_sec" => 10, "tv_usec" => 20, "tv_nsec" => 30},
        "name" => "an_attr",
        "r_dim" => %{"dim_x" => 3, "dim_y" => 0},
        "w_dim" => %{"dim_x" => 0, "dim_y" => 0},
        "err_list" => []
      }

      assert Interp.encode(ir, value) == oracle
    end
  end
end
