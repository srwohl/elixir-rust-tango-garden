defmodule Tango.CDRAttributeTest do
  use ExUnit.Case, async: true
  alias Tango.CDR

  test "round-trips AttributeValue_5 with a scalar double AttrValUnion" do
    attribute = %{
      value: {:ATT_DOUBLE, [12.5]},
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 5,
      time: %{tv_sec: 1, tv_usec: 2, tv_nsec: 3},
      name: "double_scalar",
      r_dim: %{dim_x: 1, dim_y: 0},
      w_dim: %{dim_x: 0, dim_y: 0},
      err_list: []
    }

    encoded = CDR.enc_attribute_value_5_seq(<<>>, [attribute])

    assert {[decoded], off} = CDR.dec_attribute_value_5_seq(encoded, 0)
    assert decoded.value == %{type: :ATT_DOUBLE, value: [12.5]}
    assert decoded.quality == :ATTR_VALID
    assert decoded.data_format == :SCALAR
    assert decoded.data_type == :dev_double
    assert decoded.time == %{tv_sec: 1, tv_usec: 2, tv_nsec: 3}
    assert decoded.name == "double_scalar"
    assert decoded.r_dim == %{dim_x: 1, dim_y: 0}
    assert decoded.err_list == []
    assert off == byte_size(encoded)
  end

  test "round-trips AttributeValue_5 with an encoded AttrValUnion" do
    attribute = %{
      value: {:ATT_ENCODED, [%{encoded_format: "json", encoded_data: ~s({"ok":true})}]},
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      # DEV_ENCODED CmdArgType is 28 (the AttrValUnion ATT_ENCODED tag is 13).
      data_type: 28,
      name: "encoded_scalar",
      r_dim: %{dim_x: 1, dim_y: 0}
    }

    encoded = CDR.enc_attribute_value_5_seq(<<>>, [attribute])

    assert {[decoded], off} = CDR.dec_attribute_value_5_seq(encoded, 0)

    assert decoded.value == %{
             type: :ATT_ENCODED,
             value: [%{encoded_format: "json", encoded_data: ~s({"ok":true})}]
           }

    assert decoded.data_type == :dev_encoded
    assert decoded.name == "encoded_scalar"
    assert off == byte_size(encoded)
  end

  # The encode side of the AttrValUnion used to lag the decode side; lock the
  # discriminators that were missing (ushort=7, ulong=8, ulong64=9, state=11).
  test "round-trips the unsigned + state AttrValUnion discriminators" do
    for {union, expected} <- [
          {{:ATT_USHORT, [1, 65_535]}, %{type: :ATT_USHORT, value: [1, 65_535]}},
          {{:ATT_ULONG, [0, 4_294_967_295]}, %{type: :ATT_ULONG, value: [0, 4_294_967_295]}},
          {{:ATT_ULONG64, [7]}, %{type: :ATT_ULONG64, value: [7]}},
          # ATT_STATE encodes state codes; the decoder maps them back to DevState
          # atoms (0 -> :ON, 11 -> :ALARM).
          {{:ATT_STATE, [0, 11]}, %{type: :ATT_STATE, value: [:ON, :ALARM]}}
        ] do
      encoded = CDR.enc_attr_val_union(<<>>, union)
      assert {decoded, off} = CDR.dec_attr_val_union(encoded, 0)
      assert decoded == expected
      assert off == byte_size(encoded)
    end
  end

  # enc_any/dec_any are the command in/out carriers; round-trip the types that
  # TangoTest's echo commands added (scalars + var-arrays + the *StringArrays).
  test "round-trips the command-Any types added for TangoTest parity" do
    cases = [
      {:dev_ushort, 9},
      {:dev_ulong, 4_000_000_000},
      {:dev_uchar, 200},
      {:dev_long64, -123_456_789},
      {:dev_ulong64, 123_456_789},
      {:dev_var_short_array, [-1, 2, -3]},
      {:dev_var_ushort_array, [1, 2, 3]},
      {:dev_var_ulong_array, [10, 20]},
      {:dev_var_long64_array, [-5, 5]},
      {:dev_var_ulong64_array, [5, 6]},
      {:dev_var_float_array, [1.0, 2.0]},
      {:dev_var_boolean_array, [true, false, true]}
    ]

    for {tag, value} <- cases do
      encoded = CDR.enc_any(<<>>, {tag, value})
      assert {{_tc, decoded}, _off} = CDR.dec_any(encoded, 0)
      got = if is_map(decoded), do: decoded.value, else: decoded
      assert got == value, "#{tag} round-trip mismatch: #{inspect(got)} != #{inspect(value)}"
    end
  end

  test "round-trips DevVarDoubleStringArray through Any" do
    value = %{dvalue: [1.5, 2.5], svalue: ["a", "b"]}
    encoded = CDR.enc_any(<<>>, {:dev_var_double_string_array, value})
    assert {{_tc, decoded}, _off} = CDR.dec_any(encoded, 0)
    assert decoded.dvalue == [1.5, 2.5]
    assert decoded.svalue == ["a", "b"]
  end
end
