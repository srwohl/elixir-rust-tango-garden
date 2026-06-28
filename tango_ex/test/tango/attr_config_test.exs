defmodule Tango.AttrConfigTest do
  use ExUnit.Case, async: true
  alias Tango.{AttrConfig, CDR}

  test "from_spec fills cppTango defaults and keeps data_type as a meaning atom" do
    c = AttrConfig.from_spec(%{name: "current", data_type: :dev_long, writable: :READ})

    # canonical model stores the MEANING, not a wire integer
    assert c.data_type == :dev_long
    # cppTango default label = attribute name
    assert c.label == "current"
    # UnitNotSpec
    assert c.unit == ""
    # integer default format
    assert c.format == "%d"
    # read-only -> AssocWritNotSpec
    assert c.writable_attr_name == "None"
    assert c.min_value == "Not specified"
    # scalar
    assert c.max_dim_x == 1
  end

  # Decode the leading fields shared by every AttributeConfig version.
  defp head(bin) do
    {name, o} = CDR.dec_string(bin, 0, :little)
    {writable, o} = CDR.dec_ulong(bin, o, :little)
    {data_format, o} = CDR.dec_ulong(bin, o, :little)
    {data_type, _o} = CDR.dec_long(bin, o, :little)
    %{name: name, writable: writable, data_format: data_format, data_type: data_type}
  end

  test "config_5 projection encodes data_type as the Tango CmdArgType (dev_long -> 3)" do
    c = AttrConfig.from_spec(%{name: "current", data_type: :dev_long, writable: :READ})
    h = head(CDR.enc_attribute_config_5(<<>>, c))

    assert h.name == "current"
    assert h.writable == 0
    assert h.data_format == 0
    # 3 = DEV_LONG CmdArgType, NOT the AttrValUnion discriminator 2.
    assert h.data_type == 3
  end

  test "config_2 is a flatter projection of the same model" do
    c = AttrConfig.from_spec(%{name: "name", data_type: :dev_string, writable: :READ_WRITE})
    h = head(CDR.enc_attribute_config_2(<<>>, c))

    assert h.writable == 3
    assert h.data_type == 8

    # _2 is shorter than _5 (no memorized flags / nested alarm+event / enum /
    # root / sys_extensions): same head, smaller whole.
    assert byte_size(CDR.enc_attribute_config_2(<<>>, c)) <
             byte_size(CDR.enc_attribute_config_5(<<>>, c))
  end
end
