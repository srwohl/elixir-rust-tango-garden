defmodule Tango.DeviceProxyLiveTangoTest do
  @moduledoc """
  Opt-in DeviceProxy proof against a real Tango Database + cppTango TangoTest.

  Defaults:

      TANGO_HOST=localhost:10000
      TANGO_TEST_DEV=sys/tg_test/1

  Run explicitly:

      DOCKER_NET=host ./scripts/mix.sh test --include live_tango test/tango/device_proxy_live_tango_test.exs

  If the Database is bound to a LAN address instead of container localhost, pass
  it explicitly; `scripts/mix.sh` forwards `TANGO_HOST` into the container:

      TANGO_HOST=192.168.1.48:10000 ./scripts/mix.sh test --include live_tango test/tango/device_proxy_live_tango_test.exs

  Set `TANGO_CAPTURE_DIR=/tmp/tango-captures` to persist every request/reply frame
  this test sends; the capture writer records the actual reply GIOP version and
  byte order so Rust interop can consume facts instead of assumptions.
  """
  use ExUnit.Case, async: false

  @moduletag :live_tango

  alias Tango.DeviceProxy

  @scalar_commands [
    {"DevBoolean", {:dev_boolean, true}, true},
    {"DevShort", {:dev_short, -7}, -7},
    {"DevLong", {:dev_long, 42}, 42},
    {"DevFloat", {:dev_float, 1.25}, {:float, 1.25}},
    {"DevDouble", {:dev_double, -2.5}, -2.5},
    {"DevUShort", {:dev_ushort, 9}, 9},
    {"DevULong", {:dev_ulong, 1234}, 1234},
    {"DevString", "hello from tango-elixir", "hello from tango-elixir"},
    {"DevUChar", {:dev_uchar, 200}, 200},
    {"DevLong64", {:dev_long64, 123_456_789}, 123_456_789},
    {"DevULong64", {:dev_ulong64, 123_456_789}, 123_456_789}
  ]

  @array_commands [
    {"DevVarCharArray", {:dev_var_char_array, [1, 2, 3]},
     %{type: :dev_var_char_array, value: <<1, 2, 3>>}},
    {"DevVarShortArray", {:dev_var_short_array, [-1, 2]},
     %{type: :dev_var_short_array, value: [-1, 2]}},
    {"DevVarLongArray", {:dev_var_long_array, [1, 2, 3]},
     %{type: :dev_var_long_array, value: [1, 2, 3]}},
    {"DevVarFloatArray", {:dev_var_float_array, [1.0, 2.5]},
     {:float_array, :dev_var_float_array, [1.0, 2.5]}},
    {"DevVarDoubleArray", {:dev_var_double_array, [1.0, 2.5]},
     %{type: :dev_var_double_array, value: [1.0, 2.5]}},
    {"DevVarUShortArray", {:dev_var_ushort_array, [10, 20]},
     %{type: :dev_var_ushort_array, value: [10, 20]}},
    {"DevVarULongArray", {:dev_var_ulong_array, [10, 20]},
     %{type: :dev_var_ulong_array, value: [10, 20]}},
    {"DevVarStringArray", {:dev_var_string_array, ["a", "b"]},
     %{type: :dev_var_string_array, value: ["a", "b"]}},
    {"DevVarBooleanArray", {:dev_var_boolean_array, [true, false]},
     %{type: :dev_var_boolean_array, value: [true, false]}},
    {"DevVarLong64Array", {:dev_var_long64_array, [10, 20]},
     %{type: :dev_var_long64_array, value: [10, 20]}},
    {"DevVarULong64Array", {:dev_var_ulong64_array, [10, 20]},
     %{type: :dev_var_ulong64_array, value: [10, 20]}}
  ]

  @compound_commands [
    {"DevVarLongStringArray", {:dev_var_long_string_array, %{lvalue: [1, 2], svalue: ["a"]}},
     %{type: :dev_var_long_string_array, lvalue: [1, 2], svalue: ["a"]}},
    {"DevVarDoubleStringArray",
     {:dev_var_double_string_array, %{dvalue: [1.5], svalue: ["x", "y"]}},
     %{type: :dev_var_double_string_array, dvalue: [1.5], svalue: ["x", "y"]}}
  ]

  @attr_bases ~w(boolean uchar short ushort long ulong long64 ulong64 float double string)
  @matrix_attrs for base <- @attr_bases,
                    suffix <- ~w(scalar scalar_ro spectrum image),
                    do: "#{base}_#{suffix}"
  @special_attrs ~w(enum_scalar encoded_scalar no_value)
  @all_attrs @matrix_attrs ++ @special_attrs

  @write_cases [
    {"boolean_scalar", {:dev_boolean, false}, false},
    {"short_scalar", {:dev_short, -11}, -11},
    {"ushort_scalar", {:dev_ushort, 11}, 11},
    {"long_scalar", {:dev_long, 77}, 77},
    {"ulong_scalar", {:dev_ulong, 77}, 77},
    {"long64_scalar", {:dev_long64, 77_000}, 77_000},
    {"ulong64_scalar", {:dev_ulong64, 77_000}, 77_000},
    {"float_scalar", {:dev_float, 6.5}, {:float, 6.5}},
    {"double_scalar", {:dev_double, 6.25}, 6.25},
    {"string_scalar", {:dev_string, "round-trip"}, "round-trip"},
    {"long_spectrum", {:dev_var_long_array, [9, 8, 7]}, [9, 8, 7]},
    {"double_spectrum", {:dev_var_double_array, [9.5, 8.5]}, [9.5, 8.5]},
    {"string_spectrum", {:dev_var_string_array, ["nine", "eight"]}, ["nine", "eight"]},
    {"long_image", {:dev_var_long_array, [1, 2, 3, 4]}, [1, 2, 3, 4],
     [data_format: :IMAGE, w_dim: %{dim_x: 2, dim_y: 2}]},
    {"double_image", {:dev_var_double_array, [1.0, 2.0, 3.0, 4.0]}, [1.0, 2.0, 3.0, 4.0],
     [data_format: :IMAGE, w_dim: %{dim_x: 2, dim_y: 2}]}
  ]

  setup do
    tango_host = System.get_env("TANGO_HOST") || "localhost:10000"
    device_name = System.get_env("TANGO_TEST_DEV") || "sys/tg_test/1"
    opts = live_opts(tango_host)

    case DeviceProxy.new(device_name, opts) do
      {:ok, dev} ->
        on_exit(fn -> DeviceProxy.close(dev) end)
        {:ok, dev: dev, opts: opts, tango_host: tango_host, device_name: device_name}

      {:error, reason} ->
        flunk(
          "could not resolve #{device_name} through Tango Database at #{tango_host}: " <>
            inspect(reason) <>
            ". If running through scripts/mix.sh against a host-local DB, use " <>
            "DOCKER_NET=host or pass an address reachable from the container, " <>
            "for example TANGO_HOST=192.168.1.48:10000."
        )
    end
  end

  test "resolves through the real Database and answers core identity/info", %{
    dev: dev,
    opts: opts,
    device_name: device_name
  } do
    assert dev.name == device_name
    assert dev.object_key != "database"
    assert dev.idl_version in 1..7
    assert elem(dev.version, 0) == 1

    assert :ok = DeviceProxy.ping(dev, opts)
    assert {:ok, ^device_name} = DeviceProxy.name(dev, opts)
    assert {:ok, state} = DeviceProxy.state(dev, opts)
    assert state in Tango.DevState.states()
    assert {:ok, status} = DeviceProxy.status(dev, opts)
    assert is_binary(status)
    assert {:ok, info} = DeviceProxy.info(dev, opts)
    assert is_binary(info.server_id)
    assert {:ok, adm_name} = DeviceProxy.adm_name(dev, opts)
    assert String.starts_with?(String.downcase(adm_name), "dserver/")
    assert {:ok, true} = DeviceProxy.is_a(dev, "IDL:Tango/Device:1.0", opts)
    assert {:ok, false} = DeviceProxy.non_existent(dev, opts)
  end

  test "writes a capture fixture with observed GIOP metadata", %{dev: dev, opts: opts} do
    dir =
      Path.join(System.tmp_dir!(), "tango-live-captures-#{System.unique_integer([:positive])}")

    opts = Keyword.put(opts, :capture_dir, dir)

    assert :ok = DeviceProxy.ping(dev, opts)
    [path] = Path.wildcard(Path.join(dir, "*.giop.json"))
    fixture = Jason.decode!(File.read!(path))

    assert fixture["device"]["ior_profile_version"] |> is_list()
    assert fixture["request"]["version"] |> is_list()
    assert fixture["reply"]["version"] |> is_list()
    assert fixture["reply"]["byte_order"] in ["little", "big"]
    assert fixture["request"]["operation"] == "ping"
    assert fixture["reply"]["raw_hex"] != ""
  end

  test "command list/query exposes the expected TangoTest command surface", %{
    dev: dev,
    opts: opts
  } do
    assert {:ok, commands} = DeviceProxy.command_list(dev, opts)
    names = commands |> Enum.map(& &1.cmd_name) |> MapSet.new()

    for %{cmd_name: name, in_type: in_type, out_type: out_type} <- commands do
      assert {:ok, %{cmd_name: ^name, in_type: ^in_type, out_type: ^out_type}} =
               DeviceProxy.command_query(dev, name, opts)
    end

    assert "DevLong" in names
    assert "DevVarLongArray" in names
  end

  test "echoes every TangoTest scalar command", %{dev: dev, opts: opts} do
    for {command, argin, expected} <- advertised_echoes(dev, opts, @scalar_commands) do
      assert {:ok, actual} = DeviceProxy.command_inout(dev, command, argin, opts)
      assert_value(actual, expected, command)
    end
  end

  test "echoes every TangoTest array and compound command", %{dev: dev, opts: opts} do
    for {command, argin, expected} <-
          advertised_echoes(dev, opts, @array_commands ++ @compound_commands) do
      assert {:ok, actual} = DeviceProxy.command_inout(dev, command, argin, opts)
      assert_value(actual, expected, command)
    end
  end

  test "command errors and DevVoid keep Tango exception/value shapes", %{dev: dev, opts: opts} do
    assert {:ok, nil} = DeviceProxy.command_inout(dev, "DevVoid", nil, opts)

    assert {:error, %Tango.DevFailed{errors: [%Tango.DevError{} | _]}} =
             DeviceProxy.command_inout(dev, "__no_such_command__", nil, opts)
  end

  test "reads the TangoTest attribute matrix and metadata/config", %{dev: dev, opts: opts} do
    assert {:ok, configs} = live_attribute_configs(dev, opts)
    by_name = Map.new(configs, &{&1.name, &1})

    assert Map.has_key?(by_name, "double_scalar")
    assert Map.has_key?(by_name, "long_image")

    for name <- Map.keys(by_name) do
      assert {:ok, attr} =
               DeviceProxy.read_attribute(dev, name, Keyword.put(opts, :metadata, true))

      assert attr.name == name
      assert attr.data_format in [:SCALAR, :SPECTRUM, :IMAGE, :FMT_UNKNOWN]

      case name do
        "no_value" ->
          assert attr.quality == :ATTR_INVALID
          assert [%Tango.DevError{} | _] = attr.err_list

        "enum_scalar" ->
          assert attr.data_type == :dev_enum

        "encoded_scalar" ->
          assert attr.data_type == :dev_encoded

        _ ->
          assert attr.quality in [:ATTR_VALID, :ATTR_ALARM, :ATTR_WARNING, :ATTR_CHANGING]
      end
    end

    assert by_name["double_scalar"].data_type == :dev_double
    assert by_name["long_image"].data_format == :IMAGE
    assert Map.has_key?(by_name, "enum_scalar")
  end

  test "writeable TangoTest attributes round-trip and failures keep Tango shapes", %{
    dev: dev,
    opts: opts
  } do
    assert {:ok, configs} = live_attribute_configs(dev, opts)
    writable = Map.new(configs, &{&1.name, &1.writable})

    for write_case <- @write_cases do
      {name, arg, expected, write_opts} = normalize_write_case(write_case)

      if Map.get(writable, name) in [:WRITE, :READ_WRITE, :READ_WITH_WRITE] do
        opts = Keyword.merge(opts, write_opts)
        assert :ok = DeviceProxy.write_attribute(dev, name, arg, opts)

        assert {:ok, attr} =
                 DeviceProxy.read_attribute(dev, name, Keyword.put(opts, :metadata, true))

        assert_written_value(attr, expected, name)
      end
    end

    assert {:error, %Tango.MultiDevFailed{errors: [_ | _]}} =
             DeviceProxy.write_attribute(dev, "__no_such_attr__", {:dev_double, 1.0}, opts)
  end

  defp live_opts(tango_host) do
    [tango_host: tango_host, timeout: 10_000]
    |> maybe_capture()
  end

  defp maybe_capture(opts) do
    case System.get_env("TANGO_CAPTURE_DIR") do
      nil -> opts
      "" -> opts
      dir -> Keyword.put(opts, :capture_dir, dir)
    end
  end

  defp advertised_echoes(dev, opts, commands) do
    {:ok, live} = DeviceProxy.command_list(dev, opts)
    names = live |> Enum.map(& &1.cmd_name) |> MapSet.new()
    Enum.filter(commands, fn {name, _argin, _expected} -> name in names end)
  end

  defp live_attribute_configs(dev, opts) do
    case DeviceProxy.get_attribute_config(dev, [], opts) do
      {:ok, [_ | _] = configs} -> {:ok, configs}
      _ -> live_attribute_configs_one_by_one(dev, opts)
    end
  end

  defp live_attribute_configs_one_by_one(dev, opts) do
    configs =
      @all_attrs
      |> Enum.flat_map(fn name ->
        case DeviceProxy.get_attribute_config(dev, [name], opts) do
          {:ok, [config]} -> [config]
          _ -> []
        end
      end)

    case configs do
      [] -> {:error, :no_candidate_attributes_found}
      configs -> {:ok, configs}
    end
  end

  defp assert_value(actual, {:float, expected}, label) do
    assert_in_delta actual, expected, 0.001, label
  end

  defp assert_value(%{type: type, value: actual}, {:float_array, type, expected}, label) do
    assert length(actual) == length(expected), label

    Enum.zip(actual, expected)
    |> Enum.each(fn {a, e} -> assert_in_delta a, e, 0.001, label end)
  end

  defp assert_value(actual, expected, label) do
    assert actual == expected, label
  end

  defp assert_written_value(attr, expected, label) do
    read_value =
      attr.value.value
      |> Enum.take(read_count(attr.r_dim))
      |> scalarize(attr.data_format)

    if value_matches?(read_value, expected) do
      assert true
    else
      assert contains_value?(attr.value.value, expected), label
    end
  end

  defp value_matches?(actual, {:float, expected}), do: abs(actual - expected) <= 0.001

  defp value_matches?(actual, expected) when is_list(actual) and is_list(expected) do
    actual == expected or float_list_matches?(actual, expected)
  end

  defp value_matches?(actual, expected), do: actual == expected

  defp contains_value?(actual, {:float, expected}) when is_list(actual) do
    Enum.any?(actual, &(is_number(&1) and abs(&1 - expected) <= 0.001))
  end

  defp contains_value?(actual, expected) when is_list(actual) and is_list(expected) do
    actual == expected or suffix?(actual, expected) or float_list_matches?(actual, expected)
  end

  defp contains_value?(actual, expected) when is_list(actual), do: expected in actual
  defp contains_value?(_actual, _expected), do: false

  defp suffix?(actual, expected), do: Enum.take(actual, -length(expected)) == expected

  defp float_list_matches?(actual, expected) when length(actual) == length(expected) do
    Enum.zip(actual, expected)
    |> Enum.all?(fn {a, e} -> is_number(a) and is_number(e) and abs(a - e) <= 0.001 end)
  end

  defp float_list_matches?(_actual, _expected), do: false

  defp read_count(%{dim_x: x, dim_y: y}) when y in [0, 1], do: max(x, 0)
  defp read_count(%{dim_x: x, dim_y: y}), do: max(x * y, 0)

  defp scalarize([value], :SCALAR), do: value
  defp scalarize(value, _), do: value

  defp normalize_write_case({name, arg, expected}), do: {name, arg, expected, []}
  defp normalize_write_case({name, arg, expected, opts}), do: {name, arg, expected, opts}
end
