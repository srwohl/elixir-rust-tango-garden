defmodule Tango.IORRealDBTest do
  use ExUnit.Case, async: true

  # REAL IOR from the live cppTango Database (corbaloc:iiop:192.168.1.48:10000/
  # database), captured by interop/db/db_probe. This is omniORB output — LITTLE-
  # endian, empty type_id (length 0), IIOP 1.0 profile — a different shape from
  # our orber IOR (big-endian, 1.1), so it stress-tests Tango.IOR the other way.
  @db_ior "IOR:010000000100000000000000010000000000000024000000010100000d000000" <>
            "3139322e3136382e312e343800001027080000006461746162617365"

  test "parses a real omniORB Tango Database IOR (LE, empty type_id, IIOP 1.0)" do
    assert {:ok, ior} = Tango.IOR.parse(@db_ior)
    assert ior.type_id == ""

    assert {:ok, p} = Tango.IOR.endpoint(ior)
    assert p.host == "192.168.1.48"
    assert p.port == 10000
    assert p.version == {1, 0}
    assert p.object_key == "database"
  end

  test "DeviceProxy from the DB IOR targets the right endpoint and object key" do
    assert {:ok, dev} = Tango.DeviceProxy.new_from_ior(@db_ior, name: "sys/database/2")
    assert Tango.DeviceProxy.endpoint(dev) == {"192.168.1.48", 10000}
    assert dev.object_key == "database"
  end
end
