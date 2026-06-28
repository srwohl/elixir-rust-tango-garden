defmodule Tango.TangoTestTest do
  use ExUnit.Case, async: true

  alias Tango.{DeviceServer, DeviceProxy, TangoTest}

  # ---- device-level unit checks (no sockets) ------------------------------

  describe "device surface" do
    test "declares an echo command for every scalar and array Tango type" do
      names = TangoTest.commands(nil) |> Enum.map(& &1.cmd_name) |> MapSet.new()

      for expected <- ~w(DevBoolean DevShort DevLong DevFloat DevDouble DevUShort DevULong
                         DevString DevUChar DevLong64 DevULong64 DevVarCharArray
                         DevVarShortArray DevVarLongArray DevVarFloatArray DevVarDoubleArray
                         DevVarUShortArray DevVarULongArray DevVarStringArray DevVarBooleanArray
                         DevVarLong64Array DevVarULong64Array DevVarLongStringArray
                         DevVarDoubleStringArray DevVoid SwitchStates) do
        assert expected in names, "missing command #{expected}"
      end
    end

    test "echo commands list input type == output type (it's an echo)" do
      for %{in_type: i, out_type: o, cmd_name: n} <- TangoTest.commands(nil),
          n not in ["DevVoid", "SwitchStates"] do
        assert i == o, "#{n} is not an echo (#{i} != #{o})"
      end
    end

    test "declares scalar/scalar_ro/spectrum/image for every scalar type plus specials" do
      specs = TangoTest.attributes(nil)
      names = specs |> Enum.map(& &1.name) |> MapSet.new()

      for base <- ~w(boolean uchar short ushort long ulong long64 ulong64 float double string),
          suffix <- ~w(scalar scalar_ro spectrum image) do
        assert "#{base}_#{suffix}" in names, "missing #{base}_#{suffix}"
      end

      assert "enum_scalar" in names
      assert "encoded_scalar" in names
      assert "no_value" in names

      enum = Enum.find(specs, &(&1.name == "enum_scalar"))
      assert enum.data_type == :dev_enum
      assert enum.enum_labels == ["RED", "GREEN", "BLUE"]
    end

    test "writable scalars are memorized: write then read round-trips" do
      s = TangoTest.init(name: "sys/tg_test/1")
      assert {:ok, 1000} = TangoTest.read_attribute("long_scalar", s)
      {:ok, s} = TangoTest.write_attribute("long_scalar", 7, s)
      assert {:ok, 7} = TangoTest.read_attribute("long_scalar", s)
    end

    test "read-only attributes reject writes" do
      s = TangoTest.init(name: "sys/tg_test/1")
      assert {:error, %Tango.DevFailed{}, ^s} = TangoTest.write_attribute("long_scalar_ro", 9, s)
    end

    test "no_value always raises like cppTango TangoTest" do
      s = TangoTest.init(name: "sys/tg_test/1")
      assert {:error, %Tango.DevFailed{}} = TangoTest.read_attribute("no_value", s)
    end
  end

  # ---- full round-trip through real sockets (proxy <-> server) ------------

  describe "live interop (DeviceProxy <-> DeviceServer)" do
    setup do
      {:ok, srv} =
        DeviceServer.start_link(
          device: TangoTest,
          device_args: [name: "sys/tg_test/1"],
          object_key: "elixir/test",
          ip: {127, 0, 0, 1},
          port: 0
        )

      port = DeviceServer.port(srv)
      {:ok, dev} = DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/elixir/test")
      %{dev: dev}
    end

    test "reads every scalar type with its seeded value", %{dev: dev} do
      assert {:ok, true} = DeviceProxy.read_attribute(dev, "boolean_scalar")
      # DevUChar is an octet sequence on the wire, so it decodes to a 1-byte binary.
      assert {:ok, <<200>>} = DeviceProxy.read_attribute(dev, "uchar_scalar")
      assert {:ok, -3} = DeviceProxy.read_attribute(dev, "short_scalar")
      assert {:ok, 3} = DeviceProxy.read_attribute(dev, "ushort_scalar")
      assert {:ok, 1000} = DeviceProxy.read_attribute(dev, "long_scalar")
      assert {:ok, 1000} = DeviceProxy.read_attribute(dev, "ulong_scalar")
      assert {:ok, 100_000} = DeviceProxy.read_attribute(dev, "long64_scalar")
      assert {:ok, 100_000} = DeviceProxy.read_attribute(dev, "ulong64_scalar")
      assert {:ok, f} = DeviceProxy.read_attribute(dev, "float_scalar")
      assert_in_delta f, 3.14, 0.001
      assert {:ok, 3.14159} = DeviceProxy.read_attribute(dev, "double_scalar")
      assert {:ok, "test_string"} = DeviceProxy.read_attribute(dev, "string_scalar")
    end

    test "reads spectrum (1D) values with the right dimensions", %{dev: dev} do
      assert {:ok, [1, 2, 3]} = DeviceProxy.read_attribute(dev, "long_spectrum")

      assert {:ok, ["alpha", "beta", "gamma"]} =
               DeviceProxy.read_attribute(dev, "string_spectrum")

      assert {:ok, [true, false, true]} = DeviceProxy.read_attribute(dev, "boolean_spectrum")
    end

    test "reads image (2D) values flattened row-major to dim_x*dim_y", %{dev: dev} do
      assert {:ok, attr} = DeviceProxy.read_attribute(dev, "long_image", metadata: true)
      assert attr.data_format == :IMAGE
      assert attr.r_dim == %{dim_x: 2, dim_y: 2}
      assert attr.value.value == [1, 2, 3, 4]
    end

    test "reads the enum scalar carrying its short ordinal + DevEnum data_type", %{dev: dev} do
      assert {:ok, attr} = DeviceProxy.read_attribute(dev, "enum_scalar", metadata: true)
      assert attr.data_type == :dev_enum
      assert attr.value.value == [1]
    end

    test "reads the encoded scalar (DevEncoded)", %{dev: dev} do
      assert {:ok, attr} = DeviceProxy.read_attribute(dev, "encoded_scalar", metadata: true)
      assert attr.data_type == :dev_encoded
      assert [%{encoded_format: "uint8", encoded_data: <<1, 2, 3, 4>>}] = attr.value.value
    end

    test "write then read round-trips through the wire", %{dev: dev} do
      assert :ok = DeviceProxy.write_attribute(dev, "double_scalar", {:dev_double, 2.5})
      assert {:ok, 2.5} = DeviceProxy.read_attribute(dev, "double_scalar")
    end

    test "no_value comes back as an ATTR_INVALID attribute with an error list", %{dev: dev} do
      # cppTango returns a normal reply carrying quality=ATTR_INVALID + err_list
      # for a failed read (not a GIOP exception), exactly as we do here.
      assert {:ok, attr} = DeviceProxy.read_attribute(dev, "no_value", metadata: true)
      assert attr.quality == :ATTR_INVALID
      assert [%Tango.DevError{reason: "API_AttrValueNotSet"}] = attr.err_list
    end

    test "echoes scalar command types", %{dev: dev} do
      assert {:ok, 42} = DeviceProxy.command_inout(dev, "DevLong", {:dev_long, 42})
      assert {:ok, -7} = DeviceProxy.command_inout(dev, "DevShort", {:dev_short, -7})
      assert {:ok, 9} = DeviceProxy.command_inout(dev, "DevUShort", {:dev_ushort, 9})

      assert {:ok, 123_456_789} =
               DeviceProxy.command_inout(dev, "DevLong64", {:dev_long64, 123_456_789})

      assert {:ok, "hello"} = DeviceProxy.command_inout(dev, "DevString", "hello")
    end

    test "echoes array and compound command types", %{dev: dev} do
      assert {:ok, %{value: [1, 2, 3]}} =
               DeviceProxy.command_inout(dev, "DevVarLongArray", {:dev_var_long_array, [1, 2, 3]})

      assert {:ok, %{value: [10, 20]}} =
               DeviceProxy.command_inout(
                 dev,
                 "DevVarUShortArray",
                 {:dev_var_ushort_array, [10, 20]}
               )

      assert {:ok, %{lvalue: [1, 2], svalue: ["a"]}} =
               DeviceProxy.command_inout(
                 dev,
                 "DevVarLongStringArray",
                 {:dev_var_long_string_array, %{lvalue: [1, 2], svalue: ["a"]}}
               )

      assert {:ok, %{dvalue: [1.5], svalue: ["x", "y"]}} =
               DeviceProxy.command_inout(
                 dev,
                 "DevVarDoubleStringArray",
                 {:dev_var_double_string_array, %{dvalue: [1.5], svalue: ["x", "y"]}}
               )
    end

    test "SwitchStates flips the device state", %{dev: dev} do
      assert {:ok, :RUNNING} = DeviceProxy.state(dev)
      assert {:ok, nil} = DeviceProxy.command_inout(dev, "SwitchStates", nil)
      assert {:ok, :FAULT} = DeviceProxy.state(dev)
    end
  end
end
