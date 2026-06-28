defmodule Tango.DeviceProxyTest do
  use ExUnit.Case, async: true
  alias Tango.CDR

  @tango_ior "IOR:000303030000001549444c3a54616e676f2f4465766963653a312e30000303030000" <>
               "0001000000000000009c000101010000000a3132372e302e312e31000fa1000000624f52" <>
               "42455207836806770c54616e676f5f44657669636577036b65796d0000002b8368026802" <>
               "6e08008b5cc6e798e3bc186e08013fc6ffffffffff0764000d6e6f6e6f6465406e6f686f73" <>
               "746d0000000d83640009756e646566696e65646100610002020000000100000001000000" <>
               "140003030300010001000000000001010900000000"

  test "builds a proxy that knows its connection target from an IOR" do
    assert {:ok, dev} = Tango.DeviceProxy.new_from_ior(@tango_ior, name: "sys/tg_test/1")
    assert dev.name == "sys/tg_test/1"
    assert dev.type_id == "IDL:Tango/Device:1.0"
    assert Tango.DeviceProxy.endpoint(dev) == {"127.0.1.1", 4001}
    assert dev.version == {1, 1}
  end

  test "builds a proxy from a Database corbaloc" do
    assert {:ok, dev} =
             Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:localhost:10000/database",
               name: "sys/database/2"
             )

    assert dev.name == "sys/database/2"
    assert dev.type_id == ""
    assert Tango.DeviceProxy.endpoint(dev) == {"localhost", 10000}
    assert dev.version == {1, 0}
    assert dev.object_key == "database"
  end

  test "new/2 supports IOR, corbaloc, and the Database device via tango_host" do
    assert {:ok, by_ior} = Tango.DeviceProxy.new(@tango_ior, name: "sys/tg_test/1")
    assert Tango.DeviceProxy.endpoint(by_ior) == {"127.0.1.1", 4001}

    assert {:ok, by_corbaloc} =
             Tango.DeviceProxy.new("corbaloc:iiop:localhost:10000/database",
               name: "sys/database/2"
             )

    assert Tango.DeviceProxy.endpoint(by_corbaloc) == {"localhost", 10000}

    assert {:ok, db} = Tango.DeviceProxy.new("sys/database/2", tango_host: "localhost:10000")
    assert db.name == "sys/database/2"
    assert Tango.DeviceProxy.endpoint(db) == {"localhost", 10000}
    assert db.object_key == "database"

    assert {:error, :missing_tango_host} = Tango.DeviceProxy.new("sys/tg_test/1")
  end

  test "plain GIOP proxy calls name, state, and ping" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)
        ops = serve_giop(sock, 3, [])
        send(parent, {:giop_ops, ops})
        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/database/2",
      type_id: "",
      host: "127.0.0.1",
      port: port,
      version: {1, 0},
      object_key: "database"
    }

    assert {:ok, dev} = Tango.DeviceProxy.connect(dev)
    assert {:ok, "sys/database/2"} = Tango.DeviceProxy.name(dev)
    assert {:ok, :ON} = Tango.DeviceProxy.state(dev)
    assert :ok = Tango.DeviceProxy.ping(dev)
    assert :ok = Tango.DeviceProxy.close(dev)

    assert_receive {:giop_ops, ["_get_name", "_get_state", "ping"]}
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy command_inout carries Any values" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)
        {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
        order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
        size = :binary.decode_unsigned(size_bytes, order)
        {:ok, request} = :gen_tcp.recv(sock, size)

        {request_id, "database", "command_inout", args_off} = decode_request(request, order)
        request_with_header = giop_message_body(request)
        {command, o} = CDR.dec_string(request_with_header, args_off + 12, order)
        {{_tc, argin}, _o} = CDR.dec_any(request_with_header, o, order)
        send(parent, {:command_inout_request, command, argin})

        reply =
          <<>>
          |> CDR.enc_ulong(0)
          |> CDR.enc_ulong(request_id)
          |> CDR.enc_ulong(0)
          |> CDR.enc_any_dev_var_long_string_array(%{
            lvalue: [1, 1234],
            svalue: ["sys/database/2", "IOR:abc"]
          })

        :ok =
          :gen_tcp.send(
            sock,
            <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
          )

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/database/2",
      type_id: "",
      host: "127.0.0.1",
      port: port,
      version: {1, 0},
      object_key: "database"
    }

    assert {:ok,
            %{
              type: :dev_var_long_string_array,
              lvalue: [1, 1234],
              svalue: ["sys/database/2", "IOR:abc"]
            }} = Tango.DeviceProxy.command_inout(dev, "DbImportDevice", "sys/database/2")

    assert_receive {:command_inout_request, "DbImportDevice", "sys/database/2"}
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy command_inout supports DevVoid Any" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)
        {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
        order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
        size = :binary.decode_unsigned(size_bytes, order)
        {:ok, request} = :gen_tcp.recv(sock, size)

        {request_id, "database", "command_inout", args_off} = decode_request(request, order)
        request_with_header = giop_message_body(request)
        {command, o} = CDR.dec_string(request_with_header, args_off + 12, order)
        {{:null, argin}, _o} = CDR.dec_any(request_with_header, o, order)
        send(parent, {:void_request, command, argin})

        reply =
          <<>>
          |> CDR.enc_ulong(0)
          |> CDR.enc_ulong(request_id)
          |> CDR.enc_ulong(0)
          |> CDR.enc_any_void()

        :ok =
          :gen_tcp.send(
            sock,
            <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
          )

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/database/2",
      type_id: "",
      host: "127.0.0.1",
      port: port,
      version: {1, 0},
      object_key: "database"
    }

    assert {:ok, nil} = Tango.DeviceProxy.command_inout(dev, "DevVoid", nil)
    assert_receive {:void_request, "DevVoid", nil}
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy command_inout supports typed Any carriers" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"command_inout", "DevDouble", argin, request_id} = recv_command_inout(sock)

        send(parent, {:typed_argin, argin})
        reply_command_inout_any(sock, request_id, {:dev_encoded, {"json", ~s({"ok":true})}})
        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/database/2",
      type_id: "",
      host: "127.0.0.1",
      port: port,
      version: {1, 0},
      object_key: "database"
    }

    assert {:ok, %{type: :dev_encoded, encoded_format: "json", encoded_data: ~s({"ok":true})}} =
             Tango.DeviceProxy.command_inout(
               dev,
               "DevDouble",
               {:dev_double, -2.25}
             )

    assert_receive {:typed_argin, -2.25}
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy decodes DevFailed user exceptions" do
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"command_inout", "DevEncoded", _argin, request_id} = recv_command_inout(sock)

        reply_command_inout_dev_failed(sock, request_id, %Tango.DevFailed{
          errors: [
            %Tango.DevError{
              reason: "API_CommandNotAllowed",
              severity: :ERR,
              desc: "Encoded command refused",
              origin: "TangoTest::DevEncoded"
            }
          ]
        })

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/database/2",
      type_id: "",
      host: "127.0.0.1",
      port: port,
      version: {1, 0},
      object_key: "database"
    }

    assert {:error,
            %Tango.DevFailed{
              errors: [
                %Tango.DevError{
                  reason: "API_CommandNotAllowed",
                  severity: :ERR,
                  desc: "Encoded command refused",
                  origin: "TangoTest::DevEncoded"
                }
              ]
            }} =
             Tango.DeviceProxy.command_inout(dev, "DevEncoded", {:dev_encoded, {"json", "{}"}})

    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy reads a scalar AttributeValue_5" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"read_attributes_5", ["double_scalar"], :DEV, {:CPP, 0}, request_id} =
                 recv_read_attributes_5(sock)

        send(parent, :read_attribute_request)

        reply_read_attributes_5(sock, request_id, [
          %{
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
        ])

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/tg_test/1",
      type_id: "IDL:Tango/Device_5:1.0",
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert {:ok, 12.5} = Tango.DeviceProxy.read_attribute(dev, "double_scalar")
    assert_receive :read_attribute_request
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy writes a scalar attribute via write_attributes_4" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"write_attributes_4", [attr], {:CPP, 0}, request_id} =
                 recv_write_attributes_4(sock)

        send(parent, {:write_request, attr})
        reply_void(sock, request_id)
        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/tg_test/1",
      type_id: "IDL:Tango/Device_5:1.0",
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert :ok = Tango.DeviceProxy.write_attribute(dev, "double_scalar", {:dev_double, 42.5})

    assert_receive {:write_request,
                    %{
                      name: "double_scalar",
                      value: %{type: :ATT_DOUBLE, value: [42.5]},
                      data_format: :SCALAR,
                      w_dim: %{dim_x: 1, dim_y: 0}
                    }}

    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy writes a spectrum attribute via write_attributes_4" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"write_attributes_4", [attr], {:CPP, 0}, request_id} =
                 recv_write_attributes_4(sock)

        send(parent, {:write_request, attr})
        reply_void(sock, request_id)
        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/tg_test/1",
      type_id: "IDL:Tango/Device_5:1.0",
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert :ok =
             Tango.DeviceProxy.write_attribute(
               dev,
               "double_spectrum",
               {:dev_var_double_array, [1.0, 2.0, 3.0]}
             )

    assert_receive {:write_request,
                    %{
                      name: "double_spectrum",
                      value: %{type: :ATT_DOUBLE, value: [1.0, 2.0, 3.0]},
                      data_format: :SPECTRUM,
                      w_dim: %{dim_x: 3, dim_y: 0}
                    }}

    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "derives idl_version from the IOR type_id" do
    assert {:ok, d5} =
             Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:h:1/k",
               type_id: "IDL:Tango/Device_5:1.0"
             )

    assert d5.idl_version == 5
    assert Tango.DeviceProxy.idl_version(d5) == 5

    assert {:ok, d4} =
             Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:h:1/k",
               type_id: "IDL:Tango/Device_4:1.0"
             )

    assert Tango.DeviceProxy.idl_version(d4) == 4

    assert {:ok, base} =
             Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:h:1/k",
               type_id: "IDL:Tango/Device:1.0"
             )

    assert base.idl_version == 1

    # No version in type_id -> falls back to the modern default.
    assert {:ok, db} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:h:1/k")
    assert db.idl_version == nil
    assert Tango.DeviceProxy.idl_version(db) == 5
  end

  test "read_attributes dispatches to read_attributes_4 for a Device_4 proxy" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"read_attributes_4", ["double_scalar"], :DEV, {:CPP, 0}, request_id} =
                 recv_read_attributes_5(sock)

        send(parent, :read_attributes_4_request)

        reply_read_attributes_4(sock, request_id, [
          %{
            value: {:ATT_DOUBLE, [7.5]},
            quality: :ATTR_VALID,
            data_format: :SCALAR,
            time: %{tv_sec: 1, tv_usec: 2, tv_nsec: 3},
            name: "double_scalar",
            r_dim: %{dim_x: 1, dim_y: 0},
            w_dim: %{dim_x: 0, dim_y: 0},
            err_list: []
          }
        ])

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/tg_test/1",
      type_id: "IDL:Tango/Device_4:1.0",
      idl_version: 4,
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert {:ok, 7.5} = Tango.DeviceProxy.read_attribute(dev, "double_scalar")
    assert_receive :read_attributes_4_request
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy lists commands with DevCmdInfo_2" do
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)
        {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
        order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
        size = :binary.decode_unsigned(size_bytes, order)
        {:ok, request} = :gen_tcp.recv(sock, size)

        {request_id, "database", "command_list_query_2", _args_off} =
          decode_request(request, order)

        reply_command_list_query_2(sock, request_id, [
          %{
            cmd_name: "throw_exception",
            level: :EXPERT,
            cmd_tag: 1,
            in_type: 0,
            out_type: 0,
            in_type_desc: "Void",
            out_type_desc: "Void"
          },
          %{
            cmd_name: "DevEncoded",
            level: :OPERATOR,
            cmd_tag: 2,
            in_type: 22,
            out_type: 22,
            in_type_desc: "DevEncoded",
            out_type_desc: "DevEncoded"
          }
        ])

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/tg_test/1",
      type_id: "IDL:Tango/Device_5:1.0",
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert {:ok, commands} = Tango.DeviceProxy.command_list(dev)
    assert Enum.map(commands, & &1.cmd_name) == ["throw_exception", "DevEncoded"]
    assert Enum.at(commands, 0).level == :EXPERT
    assert Enum.at(commands, 1).in_type_desc == "DevEncoded"

    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "new/2 resolves arbitrary device names through DbImportDevice" do
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"command_inout", "DbImportDevice", "sys/exported/1", request_id} =
                 recv_command_inout(sock)

        reply_command_inout(sock, request_id, %{
          lvalue: [1, 1234],
          svalue: ["sys/exported/1", @tango_ior, "6", "server/inst", "host", "TangoTest"]
        })

        :gen_tcp.close(sock)
      end)

    assert {:ok, dev} =
             Tango.DeviceProxy.new("sys/exported/1",
               host: "127.0.0.1",
               port: port
             )

    assert dev.name == "sys/exported/1"
    assert dev.object_key =~ "Tango_Device"

    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "new/2 reports unexported devices from DbImportDevice" do
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"command_inout", "DbImportDevice", "sys/tg_test/1", request_id} =
                 recv_command_inout(sock)

        reply_command_inout(sock, request_id, %{
          lvalue: [0, 0],
          svalue: ["sys/tg_test/1", "nada", "0", "TangoTest/test", "nada", "TangoTest"]
        })

        :gen_tcp.close(sock)
      end)

    assert {:error, {:device_not_exported, "sys/tg_test/1", "nada"}} =
             Tango.DeviceProxy.new("sys/tg_test/1",
               host: "127.0.0.1",
               port: port
             )

    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "plain GIOP proxy reads adm_name" do
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)
        {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
        order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
        size = :binary.decode_unsigned(size_bytes, order)
        {:ok, request} = :gen_tcp.recv(sock, size)
        {request_id, "database", "_get_adm_name", _args_off} = decode_request(request, order)

        reply =
          <<>>
          |> CDR.enc_ulong(0)
          |> CDR.enc_ulong(request_id)
          |> CDR.enc_ulong(0)
          |> CDR.enc_string("dserver/TangoTest/test")

        :gen_tcp.send(
          sock,
          <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
        )

        :gen_tcp.close(sock)
      end)

    dev = %Tango.DeviceProxy{
      name: "sys/tg_test/1",
      type_id: "IDL:Tango/Device_5:1.0",
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert {:ok, "dserver/TangoTest/test"} = Tango.DeviceProxy.adm_name(dev)
    Task.await(server)
    :gen_tcp.close(listen)
  end

  test "zmq_event_subscription_change sends DevVarStringArray and parses the rendezvous" do
    parent = self()
    {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(listen)

    server =
      Task.async(fn ->
        {:ok, sock} = :gen_tcp.accept(listen)

        assert {"command_inout", "ZmqEventSubscriptionChange", argin, request_id} =
                 recv_command_inout(sock)

        send(parent, {:sub_argin, argin})

        reply_command_inout(sock, request_id, %{
          lvalue: [1004, 5, 1000, 0, 0, 40205],
          svalue: [
            "tcp://127.0.0.1:45001",
            "tcp://127.0.0.1:45002",
            "tango://host:10000/sys/tg_test/1/double_scalar.idl5_change",
            "tango://host:10000/dserver/tangotest/test"
          ]
        })

        :gen_tcp.close(sock)
      end)

    admin = %Tango.DeviceProxy{
      name: "dserver/TangoTest/test",
      type_id: "",
      host: "127.0.0.1",
      port: port,
      version: {1, 2},
      object_key: "database"
    }

    assert {:ok, reply} =
             Tango.DeviceProxy.zmq_event_subscription_change(
               admin,
               "sys/tg_test/1",
               "double_scalar",
               "change"
             )

    assert {:ok, sub} =
             Tango.EventSubscription.from_reply(reply,
               device: "sys/tg_test/1",
               attribute: "double_scalar",
               event_type: "change"
             )

    assert sub.heartbeat_endpoint == "tcp://127.0.0.1:45001"
    assert sub.event_endpoint == "tcp://127.0.0.1:45002"
    assert sub.event_topic == "tango://host:10000/sys/tg_test/1/double_scalar.idl5_change"
    assert sub.channel_name == "tango://host:10000/dserver/tangotest/test"
    assert sub.idl_version == 5
    assert sub.zmq_release == 40205
    assert sub.alternates == []

    assert_receive {:sub_argin,
                    %{
                      type: :dev_var_string_array,
                      value: ["sys/tg_test/1", "double_scalar", "subscribe", "change", "5"]
                    }}

    Task.await(server)
    :gen_tcp.close(listen)
  end

  defp serve_giop(_sock, 0, acc), do: Enum.reverse(acc)

  defp serve_giop(sock, n, acc) do
    {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
    order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
    size = :binary.decode_unsigned(size_bytes, order)
    {:ok, request} = :gen_tcp.recv(sock, size)
    {request_id, object_key, operation, _args_off} = decode_request(request, order)
    assert object_key == "database"

    :ok = :gen_tcp.send(sock, encode_reply(request_id, operation))
    serve_giop(sock, n - 1, [operation | acc])
  end

  defp decode_request(body, order) do
    {_service_context, o} = skip_service_contexts(body, 0, order)
    {request_id, o} = CDR.dec_ulong(body, o, order)
    {_response_expected, o} = CDR.dec_boolean(body, o)
    {object_key, o} = CDR.dec_octet_seq(body, o, order)
    {operation, o} = CDR.dec_string(body, o, order)
    {_principal, o} = CDR.dec_octet_seq(body, o, order)
    {request_id, object_key, operation, o}
  end

  defp skip_service_contexts(body, off, order) do
    {n, o} = CDR.dec_ulong(body, off, order)

    Enum.reduce(1..n//1, {nil, o}, fn _, {_, acc_o} ->
      {_id, o} = CDR.dec_ulong(body, acc_o, order)
      {_data, o} = CDR.dec_octet_seq(body, o, order)
      {nil, o}
    end)
  end

  defp encode_reply(request_id, operation) do
    body =
      <<>>
      |> CDR.enc_ulong(0)
      |> CDR.enc_ulong(request_id)
      |> CDR.enc_ulong(0)
      |> encode_return(operation)

    <<"GIOP", 1, 0, 1, 1, byte_size(body)::little-unsigned-32, body::binary>>
  end

  defp encode_return(acc, "_get_name"), do: CDR.enc_string(acc, "sys/database/2")
  defp encode_return(acc, "_get_state"), do: CDR.enc_long(acc, 0)
  defp encode_return(acc, "ping"), do: acc

  defp recv_command_inout(sock) do
    {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
    order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
    size = :binary.decode_unsigned(size_bytes, order)
    {:ok, request} = :gen_tcp.recv(sock, size)

    {request_id, "database", operation, args_off} = decode_request(request, order)
    request_with_header = giop_message_body(request)
    {command, o} = CDR.dec_string(request_with_header, args_off + 12, order)
    {{_tc, argin}, _o} = CDR.dec_any(request_with_header, o, order)
    {operation, command, argin, request_id}
  end

  defp recv_read_attributes_5(sock) do
    {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
    order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
    size = :binary.decode_unsigned(size_bytes, order)
    {:ok, request} = :gen_tcp.recv(sock, size)

    {request_id, "database", operation, args_off} = decode_request(request, order)
    request_with_header = giop_message_body(request)
    {names, o} = CDR.dec_string_seq(request_with_header, args_off + 12, order)
    {source, o} = decode_dev_source(request_with_header, o, order)
    {clnt_ident, _o} = decode_clnt_ident(request_with_header, o, order)
    {operation, names, source, clnt_ident, request_id}
  end

  defp recv_write_attributes_4(sock) do
    {:ok, <<"GIOP", 1, 0, flags, 0, size_bytes::binary-size(4)>>} = :gen_tcp.recv(sock, 12)
    order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
    size = :binary.decode_unsigned(size_bytes, order)
    {:ok, request} = :gen_tcp.recv(sock, size)

    {request_id, "database", operation, args_off} = decode_request(request, order)
    body = giop_message_body(request)
    {count, o} = CDR.dec_ulong(body, args_off + 12, order)

    {attrs, o} =
      Enum.map_reduce(1..count//1, o, fn _, acc_o ->
        decode_attribute_value_4(body, acc_o, order)
      end)

    {clnt_ident, _o} = decode_clnt_ident(body, o, order)
    {operation, attrs, clnt_ident, request_id}
  end

  defp decode_attribute_value_4(body, off, order) do
    {value, o} = CDR.dec_attr_val_union(body, off, order)
    {quality, o} = CDR.dec_ulong(body, o, order)
    {data_format, o} = CDR.dec_ulong(body, o, order)
    {sec, o} = CDR.dec_long(body, o, order)
    {usec, o} = CDR.dec_long(body, o, order)
    {nsec, o} = CDR.dec_long(body, o, order)
    {name, o} = CDR.dec_string(body, o, order)
    {r_x, o} = CDR.dec_long(body, o, order)
    {r_y, o} = CDR.dec_long(body, o, order)
    {w_x, o} = CDR.dec_long(body, o, order)
    {w_y, o} = CDR.dec_long(body, o, order)
    {err_count, o} = CDR.dec_ulong(body, o, order)
    0 = err_count

    attr = %{
      value: value,
      quality: attr_quality(quality),
      data_format: attr_data_format(data_format),
      time: %{tv_sec: sec, tv_usec: usec, tv_nsec: nsec},
      name: name,
      r_dim: %{dim_x: r_x, dim_y: r_y},
      w_dim: %{dim_x: w_x, dim_y: w_y}
    }

    {attr, o}
  end

  defp attr_quality(0), do: :ATTR_VALID
  defp attr_quality(n), do: n

  defp attr_data_format(0), do: :SCALAR
  defp attr_data_format(1), do: :SPECTRUM
  defp attr_data_format(2), do: :IMAGE
  defp attr_data_format(n), do: n

  defp reply_void(sock, request_id) do
    reply =
      <<>>
      |> CDR.enc_ulong(0)
      |> CDR.enc_ulong(request_id)
      |> CDR.enc_ulong(0)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end

  defp decode_dev_source(body, off, order) do
    case CDR.dec_ulong(body, off, order) do
      {0, o} -> {:DEV, o}
      {1, o} -> {:CACHE, o}
      {2, o} -> {:CACHE_DEV, o}
      {n, o} -> {{:unknown_dev_source, n}, o}
    end
  end

  defp decode_clnt_ident(body, off, order) do
    case CDR.dec_ulong(body, off, order) do
      {0, o} ->
        {cpp, o} = CDR.dec_ulong(body, o, order)
        {{:CPP, cpp}, o}

      {n, o} ->
        {{:unknown_clnt_ident, n}, o}
    end
  end

  defp giop_message_body(body), do: <<0::96, body::binary>>

  defp reply_command_inout(sock, request_id, value) do
    reply =
      <<>>
      |> CDR.enc_ulong(0)
      |> CDR.enc_ulong(request_id)
      |> CDR.enc_ulong(0)
      |> CDR.enc_any_dev_var_long_string_array(value)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end

  defp reply_command_inout_any(sock, request_id, value) do
    reply =
      <<>>
      |> CDR.enc_ulong(0)
      |> CDR.enc_ulong(request_id)
      |> CDR.enc_ulong(0)
      |> CDR.enc_any(value)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end

  defp reply_command_inout_dev_failed(sock, request_id, exception) do
    reply =
      <<>>
      |> CDR.enc_ulong(0)
      |> CDR.enc_ulong(request_id)
      |> CDR.enc_ulong(1)
      |> CDR.enc_dev_failed_exception(exception)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end

  defp reply_read_attributes_5(sock, request_id, attributes) do
    reply =
      CDR.encode_at(12, fn acc ->
        acc
        |> CDR.enc_ulong(0)
        |> CDR.enc_ulong(request_id)
        |> CDR.enc_ulong(0)
        |> CDR.enc_attribute_value_5_seq(attributes)
      end)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end

  defp reply_read_attributes_4(sock, request_id, attributes) do
    reply =
      CDR.encode_at(12, fn acc ->
        acc
        |> CDR.enc_ulong(0)
        |> CDR.enc_ulong(request_id)
        |> CDR.enc_ulong(0)
        |> CDR.enc_attribute_value_4_seq(attributes)
      end)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end

  defp reply_command_list_query_2(sock, request_id, commands) do
    reply =
      CDR.encode_at(12, fn acc ->
        acc
        |> CDR.enc_ulong(0)
        |> CDR.enc_ulong(request_id)
        |> CDR.enc_ulong(0)
        |> CDR.enc_dev_cmd_info_2_seq(commands)
      end)

    :gen_tcp.send(
      sock,
      <<"GIOP", 1, 0, 1, 1, byte_size(reply)::little-unsigned-32, reply::binary>>
    )
  end
end
