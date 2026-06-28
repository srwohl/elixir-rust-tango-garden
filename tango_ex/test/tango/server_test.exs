defmodule Tango.ServerTest do
  @moduledoc """
  B0 acceptance: the validated `Tango.DeviceProxy` talks to the new phase-08 tree
  (`Tango.Server` → per-device `Tango.Device.Server`) over real sockets exactly as
  it talks to the legacy `Tango.DeviceServer`. This is the identity/command/attr
  oracle from `device_server_test.exs`, minus the ZMQ event case (events move off
  the call path in B3).
  """
  use ExUnit.Case, async: true

  defmodule DemoDevice do
    @behaviour Tango.Device

    @impl true
    def init(opts),
      do: %{
        name: Keyword.fetch!(opts, :name),
        state: Keyword.get(opts, :state, :ON),
        counter: 0,
        double_scalar: 1.5,
        long_scalar: 42
      }

    @impl true
    def name(s), do: s.name

    @impl true
    def dev_state(s), do: s.state

    @impl true
    def status(s), do: "DemoDevice is #{s.state}"

    @impl true
    def command_inout("Echo", argin, s), do: {:ok, argin, s}

    def command_inout("Increment", _argin, s) do
      s = %{s | counter: s.counter + 1}
      {:ok, {:dev_long, s.counter}, s}
    end

    def command_inout(cmd, _argin, s) do
      failure =
        Tango.DevFailed.new([
          %Tango.DevError{
            reason: "API_CommandNotFound",
            severity: :ERR,
            desc: "No command #{cmd}",
            origin: "DemoDevice"
          }
        ])

      {:error, failure, s}
    end

    @impl true
    def commands(_s) do
      [
        %{cmd_name: "Echo", in_type: 8, out_type: 8, in_type_desc: "str", out_type_desc: "str"},
        %{
          cmd_name: "Increment",
          in_type: 0,
          out_type: 3,
          in_type_desc: "void",
          out_type_desc: "count"
        }
      ]
    end

    @impl true
    def attributes(_s) do
      [
        %{
          name: "double_scalar",
          data_type: :dev_double,
          data_format: :SCALAR,
          writable: :READ_WRITE
        },
        %{
          name: "long_scalar",
          data_type: :dev_long,
          data_format: :SCALAR,
          writable: :READ
        }
      ]
    end

    @impl true
    def read_attribute("double_scalar", s), do: {:ok, s.double_scalar}
    def read_attribute("long_scalar", s), do: {:ok, s.long_scalar}

    def read_attribute(name, _s) do
      {:error,
       Tango.DevFailed.new([
         %Tango.DevError{
           reason: "API_AttrNotFound",
           severity: :ERR,
           desc: name,
           origin: "DemoDevice"
         }
       ])}
    end

    @impl true
    def write_attribute("double_scalar", v, s), do: {:ok, %{s | double_scalar: v}}

    def write_attribute(name, _v, s) do
      {:error,
       Tango.DevFailed.new([
         %Tango.DevError{
           reason: "API_AttrNotFound",
           severity: :ERR,
           desc: name,
           origin: "DemoDevice"
         }
       ]), s}
    end
  end

  setup do
    {:ok, sup} =
      Tango.Server.start_link(
        device: DemoDevice,
        device_args: [name: "sys/elixir/1", state: :RUNNING],
        object_key: "elixir/dev"
      )

    port = Tango.Server.port(sup)
    {:ok, dev} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/elixir/dev")
    {:ok, sup: sup, dev: dev}
  end

  test "DeviceProxy round-trips ping/name/state/status against the new tree", %{dev: dev} do
    assert :ok = Tango.DeviceProxy.ping(dev)
    assert {:ok, "sys/elixir/1"} = Tango.DeviceProxy.name(dev)
    assert {:ok, :RUNNING} = Tango.DeviceProxy.state(dev)
    assert {:ok, "DemoDevice is RUNNING"} = Tango.DeviceProxy.status(dev)
  end

  test "the instance's generated IOR drives the client end-to-end", %{sup: sup} do
    ior = Tango.Server.ior(sup, type_id: "IDL:Tango/Device_5:1.0")

    assert {:ok, dev} = Tango.DeviceProxy.new_from_ior(ior, name: "sys/elixir/1")
    assert dev.type_id == "IDL:Tango/Device_5:1.0"
    assert dev.idl_version == 5
    assert dev.version == {1, 0}
    assert :ok = Tango.DeviceProxy.ping(dev)
    assert {:ok, "sys/elixir/1"} = Tango.DeviceProxy.name(dev)
    assert {:ok, :RUNNING} = Tango.DeviceProxy.state(dev)
  end

  test "addressing the wrong object key yields a system exception", %{dev: dev} do
    wrong = %{dev | object_key: "no/such/key"}
    assert {:error, {:giop_reply, :system_exception}} = Tango.DeviceProxy.ping(wrong)
  end

  test "command_inout dispatches to the device, mutates state, and echoes Any", %{dev: dev} do
    assert {:ok, "hi"} = Tango.DeviceProxy.command_inout(dev, "Echo", "hi")
    assert {:ok, 1} = Tango.DeviceProxy.command_inout(dev, "Increment", nil)
    assert {:ok, 2} = Tango.DeviceProxy.command_inout(dev, "Increment", nil)
  end

  test "an unknown command yields a DevFailed user exception", %{dev: dev} do
    assert {:error, %Tango.DevFailed{errors: [%Tango.DevError{reason: "API_CommandNotFound"}]}} =
             Tango.DeviceProxy.command_inout(dev, "NoSuchCommand", nil)
  end

  test "serves the built-in admin (dserver) device as a second per-device process", %{sup: sup} do
    port = Tango.Server.port(sup)
    {:ok, adm} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/dserver")

    assert :ok = Tango.DeviceProxy.ping(adm)
    assert {:ok, "dserver/ElixirServer/test"} = Tango.DeviceProxy.name(adm)
    assert {:ok, :ON} = Tango.DeviceProxy.state(adm)

    assert {:ok, %{type: :dev_var_string_array, value: []}} =
             Tango.DeviceProxy.command_inout(adm, "DevPollStatus", "sys/elixir/1")

    assert {:ok, %{type: :dev_var_string_array, value: ["sys/elixir/1"]}} =
             Tango.DeviceProxy.command_inout(adm, "QueryDevice", nil)
  end

  test "command_list_query_2 returns declared plus built-in State/Status/Init commands",
       %{dev: dev} do
    assert {:ok, commands} = Tango.DeviceProxy.command_list(dev)
    names = Enum.map(commands, & &1.cmd_name)
    assert names == ["Echo", "Increment", "State", "Status", "Init"]
    assert Enum.find(commands, &(&1.cmd_name == "Increment")).out_type == 3
  end

  test "built-in State/Status commands resolve from device state", %{dev: dev} do
    assert {:ok, %{type: :dev_state, value: state}} =
             Tango.DeviceProxy.command_inout(dev, "State", nil)

    assert state in Tango.DevState.states()

    assert {:ok, status} = Tango.DeviceProxy.command_inout(dev, "Status", nil)
    assert is_binary(status)
  end

  test "read_attribute / write_attribute round-trip through the new tree", %{dev: dev} do
    assert {:ok, 1.5} = Tango.DeviceProxy.read_attribute(dev, "double_scalar")
    assert :ok = Tango.DeviceProxy.write_attribute(dev, "double_scalar", {:dev_double, 7.25})
    assert {:ok, 7.25} = Tango.DeviceProxy.read_attribute(dev, "double_scalar")
  end

  test "AttributeValue_5 data_type carries the Tango CmdArgType (cppTango)", %{dev: dev} do
    assert {:ok, attr} = Tango.DeviceProxy.read_attribute(dev, "long_scalar", metadata: true)
    assert attr.value == %{type: :ATT_LONG, value: [42]}
    assert attr.data_type == :dev_long
  end

  test "reading an unknown attribute returns ATTR_INVALID with errors", %{dev: dev} do
    assert {:ok, attr} = Tango.DeviceProxy.read_attribute(dev, "nope", metadata: true)
    assert attr.quality == :ATTR_INVALID
    assert [%Tango.DevError{reason: "API_AttrNotFound"}] = attr.err_list
  end

  test "writing an unknown attribute returns a MultiDevFailed", %{dev: dev} do
    assert {:error, %Tango.MultiDevFailed{errors: [named]}} =
             Tango.DeviceProxy.write_attribute(dev, "nope", {:dev_double, 1.0})

    assert named.name == "nope"
    assert [%Tango.DevError{reason: "API_AttrNotFound"}] = named.errors
  end

  test "Device::info returns a DevInfo", %{dev: dev} do
    assert {:ok, info} = Tango.DeviceProxy.info(dev)
    assert info.dev_class == "ElixirDevice"
    assert info.server_id == "ElixirServer/test"
    assert info.server_version == 5
  end

  test "CORBA _is_a / _non_existent answer the stock-ORB connect path", %{dev: dev} do
    {:ok, sock} = Tango.GIOP.connect(dev.host, dev.port)

    assert true == is_a(sock, dev.object_key, "IDL:Tango/Device:1.0")
    assert true == is_a(sock, dev.object_key, "IDL:Tango/Device_5:1.0")
    assert false == is_a(sock, dev.object_key, "IDL:Tango/Device_6:1.0")

    {:ok, :ok, rbody, off, _order} = Tango.GIOP.invoke(sock, 9, dev.object_key, "_non_existent")
    {non_existent, _} = Tango.CDR.dec_boolean(rbody, off)
    assert non_existent == false
    :gen_tcp.close(sock)
  end

  defp is_a(sock, object_key, repo_id) do
    arg =
      object_key
      |> Tango.GIOP.request_argument_message_offset("_is_a")
      |> Tango.CDR.encode_at(fn acc -> Tango.CDR.enc_string(acc, repo_id) end)

    {:ok, :ok, rbody, off, _order} = Tango.GIOP.invoke(sock, 1, object_key, "_is_a", arg)
    {result, _} = Tango.CDR.dec_boolean(rbody, off)
    result
  end

  # ---- B1: real acceptor properties --------------------------------------

  test "the acceptor serves many concurrent connections", %{sup: sup} do
    port = Tango.Server.port(sup)

    results =
      1..25
      |> Task.async_stream(
        fn _ ->
          {:ok, dev} =
            Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/elixir/dev")

          Tango.DeviceProxy.command_inout(dev, "Echo", "hi")
        end,
        max_concurrency: 25,
        timeout: 10_000
      )
      |> Enum.map(fn {:ok, r} -> r end)

    assert Enum.all?(results, &(&1 == {:ok, "hi"}))
  end

  test "a malformed (non-GIOP) connection is dropped without disturbing the server",
       %{sup: sup, dev: dev} do
    port = Tango.Server.port(sup)
    {:ok, junk} = :gen_tcp.connect(~c"127.0.0.1", port, [:binary, active: false])
    :ok = :gen_tcp.send(junk, "this is not a GIOP message")

    # The connection's framing fails and it is closed; neighbours are untouched.
    assert {:error, :closed} = :gen_tcp.recv(junk, 0, 1_000)
    :gen_tcp.close(junk)

    assert :ok = Tango.DeviceProxy.ping(dev)
    assert {:ok, "hi"} = Tango.DeviceProxy.command_inout(dev, "Echo", "hi")
  end
end
