defmodule Tango.IORTest do
  use ExUnit.Case, async: true

  # The actual stringified IOR emitted by our orber Tango `Device` server in Q2
  # (docs/02-findings-q2.md). Real Tango wire data, not synthetic.
  @tango_ior "IOR:000303030000001549444c3a54616e676f2f4465766963653a312e30000303030000" <>
               "0001000000000000009c000101010000000a3132372e302e312e31000fa1000000624f52" <>
               "42455207836806770c54616e676f5f44657669636577036b65796d0000002b8368026802" <>
               "6e08008b5cc6e798e3bc186e08013fc6ffffffffff0764000d6e6f6e6f6465406e6f686f73" <>
               "746d0000000d83640009756e646566696e65646100610002020000000100000001000000" <>
               "140003030300010001000000000001010900000000"

  test "encode/1 round-trips through parse/1" do
    ior = Tango.IOR.build("IDL:Tango/Device_5:1.0", "127.0.0.1", 45123, "elixir/dev")

    assert {:ok, parsed} = Tango.IOR.parse(Tango.IOR.encode(ior))
    assert parsed.type_id == "IDL:Tango/Device_5:1.0"
    assert {:ok, p} = Tango.IOR.endpoint(parsed)
    assert p.host == "127.0.0.1"
    assert p.port == 45123
    assert p.version == {1, 0}
    assert p.object_key == "elixir/dev"
  end

  test "parses repository id and IIOP endpoint from a real Tango IOR" do
    assert {:ok, ior} = Tango.IOR.parse(@tango_ior)
    assert ior.type_id == "IDL:Tango/Device:1.0"

    assert {:ok, p} = Tango.IOR.endpoint(ior)
    assert p.host == "127.0.1.1"
    assert p.port == 4001
    assert p.version == {1, 1}
    # orber object keys begin with "ORBER" and embed the interface name
    assert String.starts_with?(p.object_key, "ORBER")
    assert p.object_key =~ "Tango_Device"
  end

  test "rejects non-IOR input" do
    assert {:error, :not_an_ior} = Tango.IOR.parse("corbaloc::host:1234/key")
  end
end
