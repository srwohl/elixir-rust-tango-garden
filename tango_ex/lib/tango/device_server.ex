defmodule Tango.DeviceServer do
  @moduledoc """
  A pure-Elixir Tango device server — the server-side mirror of
  `Tango.DeviceProxy`. It listens for GIOP/IIOP connections, parses each Request
  with `Tango.GIOP`, dispatches the operation to a `Tango.Device` module, and
  encodes the GIOP Reply. No orber/CORBA dependency.

  Slice 1 serves the read-only `Device` identity operations (`ping`,
  `_get_name`, `_get_state`, `_get_status`) for a single object. Unknown
  operations return a CORBA `BAD_OPERATION` system exception.

  Start it with a device module and an object key:

      {:ok, srv} =
        Tango.DeviceServer.start_link(
          device: MyDevice,
          device_args: [name: "sys/elixir/1"],
          object_key: "elixir/dev"
        )

      port = Tango.DeviceServer.port(srv)

  A `Tango.DeviceProxy` can then reach it via
  `corbaloc:iiop:127.0.0.1:<port>/elixir/dev`.
  """
  use GenServer

  alias Tango.{CDR, DevState, GIOP}

  @bad_operation "IDL:omg.org/CORBA/BAD_OPERATION:1.0"
  @object_not_exist "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0"

  # ---- public API --------------------------------------------------------

  @doc "Start a device server. See the module doc for options."
  @spec start_link(keyword()) :: GenServer.on_start()
  def start_link(opts) do
    {gen_opts, opts} = Keyword.split(opts, [:name])
    GenServer.start_link(__MODULE__, opts, gen_opts)
  end

  @doc "The TCP port the server is listening on."
  @spec port(GenServer.server()) :: :inet.port_number()
  def port(server), do: GenServer.call(server, :port)

  @doc """
  Push a change event for `attribute` on the main device. Reads the current value
  and PUBs a 4-frame Tango event to subscribers. No-op until a client has
  subscribed (which lazily starts the event sockets). Returns `:ok`, or
  `{:error, :no_subscription}` if events aren't active yet.
  """
  @spec push_change_event(GenServer.server(), binary()) :: :ok | {:error, term()}
  def push_change_event(server, attribute) when is_binary(attribute) do
    GenServer.call(server, {:push_change_event, attribute})
  end

  @doc "The object key clients must address (the corbaloc/IOR key)."
  @spec object_key(GenServer.server()) :: binary()
  def object_key(server), do: GenServer.call(server, :object_key)

  @doc """
  A stringified IOR advertising this server, for handing to a client directly or
  exporting to the Tango Database.

  `host` defaults to the loopback address the server listens on; pass a reachable
  host/IP for off-box clients. The IOR advertises IIOP 1.0 to match the server.
  """
  @spec ior(GenServer.server(), keyword()) :: binary()
  def ior(server, opts \\ []) do
    build_ior(GenServer.call(server, :ior_info), opts)
  end

  defp build_ior(info, opts) do
    host = Keyword.get(opts, :host, info.host)
    type_id = Keyword.get(opts, :type_id, info.type_id)

    type_id
    |> Tango.IOR.build(host, info.port, info.object_key)
    |> Tango.IOR.encode()
  end

  @doc """
  The Database commands (and their `DevVarStringArray` args) that register this
  server's device, as `[{command, argin}]`. Pure, so it is easy to test.

  - `DbAddDevice` defines the device: `[server, name, class]`
  - `DbExportDevice` exports the running instance: `[name, ior, host, pid, version]`
  """
  @spec registration_payloads(map(), keyword()) :: [{binary(), [binary()]}]
  def registration_payloads(info, opts \\ []) do
    device = Keyword.get(opts, :device_name, info.name)
    class = Keyword.get(opts, :class, "ElixirDevice")
    server = Keyword.get(opts, :server, "ElixirServer/test")
    version = Keyword.get(opts, :version, "5")
    host = Keyword.get(opts, :host, info.host)
    pid = Keyword.get(opts, :pid, 0)
    ior = build_ior(info, opts)

    [
      {"DbAddDevice", [server, device, class]},
      {"DbExportDevice", [device, ior, host, to_string(pid), version]}
    ]
  end

  @doc """
  Register this device in the Tango Database so a stock client can resolve it by
  name. Runs `DbAddDevice` then `DbExportDevice` against the Database via our own
  client. Pass `:tango_host`/`:host`+`:port`/`TANGO_HOST` (as `Tango.DeviceProxy.new/2`)
  plus optional `:class`, `:server`, `:device_name`, `:version`, `:pid`.
  """
  @spec register(GenServer.server(), keyword()) :: :ok | {:error, term()}
  def register(server, opts \\ []) do
    reg = GenServer.call(server, :registration_info)

    with {:ok, db} <- Tango.DeviceProxy.new("sys/database/2", opts) do
      Enum.reduce_while(reg.objects, :ok, fn obj, _ ->
        info = %{
          host: reg.host,
          port: reg.port,
          object_key: obj.object_key,
          type_id: obj.type_id,
          name: obj.name
        }

        obj_opts =
          Keyword.merge(opts, class: obj.dev_class, server: reg.server_id, device_name: obj.name)

        case run_db_commands(db, registration_payloads(info, obj_opts)) do
          :ok -> {:cont, :ok}
          error -> {:halt, error}
        end
      end)
    end
  end

  defp run_db_commands(db, payloads) do
    Enum.reduce_while(payloads, :ok, fn {cmd, argin}, _ ->
      case Tango.DeviceProxy.command_inout(db, cmd, {:dev_var_string_array, argin}) do
        {:ok, _} -> {:cont, :ok}
        error -> {:halt, error}
      end
    end)
  end

  @doc "Remove this server's devices (including the admin device) from the Database."
  @spec unregister(GenServer.server(), keyword()) :: :ok | {:error, term()}
  def unregister(server, opts \\ []) do
    reg = GenServer.call(server, :registration_info)

    with {:ok, db} <- Tango.DeviceProxy.new("sys/database/2", opts) do
      Enum.reduce_while(reg.objects, :ok, fn obj, _ ->
        case Tango.DeviceProxy.command_inout(db, "DbDeleteDevice", obj.name) do
          {:ok, _} -> {:cont, :ok}
          error -> {:halt, error}
        end
      end)
    end
  end

  # ---- GenServer ---------------------------------------------------------

  @impl true
  def init(opts) do
    Process.flag(:trap_exit, true)
    device_mod = Keyword.fetch!(opts, :device)
    device_state = device_mod.init(Keyword.get(opts, :device_args, []))
    main_key = Keyword.get(opts, :object_key, "Tango/Device")
    dev_class = Keyword.get(opts, :class, "ElixirDevice")
    server_id = Keyword.get(opts, :server, "ElixirServer/test")
    listen_ip = Keyword.get(opts, :ip, {127, 0, 0, 1})

    main = %{
      name: device_mod.name(device_state),
      type_id: Keyword.get(opts, :type_id, "IDL:Tango/Device_5:1.0"),
      dev_class: dev_class,
      mod: device_mod,
      state: device_state
    }

    objects = %{main_key => main}
    objects = maybe_add_admin(objects, opts, server_id, main, dev_class)

    {:ok, listen} =
      :gen_tcp.listen(Keyword.get(opts, :port, 0), [
        :binary,
        active: false,
        packet: :raw,
        reuseaddr: true,
        ip: listen_ip
      ])

    {:ok, port} = :inet.port(listen)
    server = self()
    acceptor = spawn_link(fn -> accept_loop(listen, server) end)

    host = :inet.ntoa(listen_ip) |> to_string()

    {:ok,
     %{
       listen: listen,
       port: port,
       host: host,
       main_key: main_key,
       objects: objects,
       server_id: server_id,
       server_version: Keyword.get(opts, :server_version, 5),
       doc_url: Keyword.get(opts, :doc_url, ""),
       trace: Keyword.get(opts, :trace, System.get_env("TANGO_TRACE") != nil),
       acceptor: acceptor,
       # --- ZMQ events (lazily started on first ZmqEventSubscriptionChange) ---
       events: nil,
       event_host:
         Keyword.get(opts, :event_host, System.get_env("ADVERTISE_HOST") || "127.0.0.1"),
       fqdn_prefix: Keyword.get(opts, :fqdn_prefix, default_fqdn_prefix(opts)),
       heartbeat_ms: Keyword.get(opts, :heartbeat_ms, 1000)
     }}
  end

  # Topic prefix cppTango derives from TANGO_HOST, e.g. "tango://localhost:10000/".
  # Self-consistency matters more than exactness: a subscribing client filters on
  # the topic we return, so we just need to use the same prefix on both sides.
  defp default_fqdn_prefix(opts) do
    case Keyword.get(opts, :tango_host) || System.get_env("TANGO_HOST") do
      nil -> "tango://127.0.0.1:10000/"
      host -> "tango://#{host}/"
    end
  end

  # Add the dserver/<Server>/<instance> admin device unless disabled.
  defp maybe_add_admin(objects, opts, server_id, main, dev_class) do
    if Keyword.get(opts, :admin, true) do
      admin_key = Keyword.get(opts, :admin_object_key, "dserver")

      admin = %{
        name: "dserver/" <> server_id,
        # Advertise the modern interface so stock clients (Jive/PyTango) use the
        # versioned ops we serve (command_list_query_2, …) instead of the v1
        # ops (command_list_query) they fall back to for a bare Device:1.0.
        type_id: "IDL:Tango/Device_5:1.0",
        dev_class: "DServer",
        mod: Tango.AdminDevice,
        state:
          Tango.AdminDevice.init(
            name: "dserver/" <> server_id,
            server_id: server_id,
            devices: [main.name],
            classes: [dev_class]
          )
      }

      Map.put(objects, admin_key, admin)
    else
      objects
    end
  end

  @impl true
  def handle_call(:port, _from, st), do: {:reply, st.port, st}
  def handle_call(:object_key, _from, st), do: {:reply, st.main_key, st}

  def handle_call(:ior_info, _from, st) do
    {:reply, object_info(st, st.main_key), st}
  end

  def handle_call(:registration_info, _from, st) do
    objects =
      Enum.map(st.objects, fn {key, obj} ->
        %{object_key: key, name: obj.name, type_id: obj.type_id, dev_class: obj.dev_class}
      end)

    {:reply, %{host: st.host, port: st.port, server_id: st.server_id, objects: objects}, st}
  end

  def handle_call({:dispatch, req}, _from, st) do
    {status, return_fun, st} = dispatch(req, st)
    {:reply, {status, return_fun}, st}
  end

  def handle_call({:push_change_event, attr}, _from, st) do
    case st.events do
      nil ->
        {:reply, {:error, :no_subscription}, st}

      ev ->
        obj = Map.fetch!(st.objects, st.main_key)
        av = read_one_attribute(obj, attr)
        topic = event_topic(st.fqdn_prefix, obj.name, attr, "idl5_change")
        frames = Tango.Event.encode_event(topic, ev.ctr, av)
        :ok = :chumak.send_multipart(ev.event_pub, frames)
        {:reply, :ok, %{st | events: %{ev | ctr: ev.ctr + 1}}}
    end
  end

  defp object_info(st, key) do
    obj = Map.fetch!(st.objects, key)
    %{host: st.host, port: st.port, object_key: key, type_id: obj.type_id, name: obj.name}
  end

  @impl true
  def handle_info(:heartbeat, %{events: nil} = st), do: {:noreply, st}

  def handle_info(:heartbeat, %{events: ev} = st) do
    :chumak.send_multipart(ev.heartbeat_pub, Tango.Event.encode_heartbeat(ev.heartbeat_topic))
    Process.send_after(self(), :heartbeat, st.heartbeat_ms)
    {:noreply, st}
  end

  def handle_info({:EXIT, _pid, _reason}, st), do: {:noreply, st}
  def handle_info(_msg, st), do: {:noreply, st}

  @impl true
  def terminate(_reason, st) do
    :gen_tcp.close(st.listen)

    case st.events do
      nil ->
        :ok

      ev ->
        # chumak sockets are gen_servers with no public stop; kill them.
        for pid <- [ev.heartbeat_pub, ev.event_pub], is_pid(pid), do: Process.exit(pid, :kill)
        :ok
    end
  end

  # ---- acceptor / connection loops (separate processes) ------------------

  defp accept_loop(listen, server) do
    case :gen_tcp.accept(listen) do
      {:ok, sock} ->
        pid = spawn(fn -> conn_loop(sock, server) end)
        :gen_tcp.controlling_process(sock, pid)
        accept_loop(listen, server)

      {:error, :closed} ->
        :ok

      {:error, _} ->
        accept_loop(listen, server)
    end
  end

  defp conn_loop(sock, server) do
    case read_message(sock) do
      {:ok, :request, body, order} ->
        req = GIOP.parse_request(body, order)

        if req.response_expected do
          {status, return_fun} = GenServer.call(server, {:dispatch, req})
          :gen_tcp.send(sock, GIOP.encode_reply(req.request_id, status, return_fun))
        end

        conn_loop(sock, server)

      _ ->
        :gen_tcp.close(sock)
    end
  end

  defp read_message(sock) do
    with {:ok, <<"GIOP", _maj, _min, flags, msgtype, size_b::binary-size(4)>>} <-
           :gen_tcp.recv(sock, 12) do
      order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
      size = :binary.decode_unsigned(size_b, order)

      with {:ok, body} <- recv_body(sock, size) do
        {:ok, GIOP.message_type(msgtype), body, order}
      end
    end
  end

  defp recv_body(_sock, 0), do: {:ok, <<>>}
  defp recv_body(sock, size), do: :gen_tcp.recv(sock, size)

  # ---- operation dispatch (runs inside the GenServer) --------------------

  defp dispatch(req, st) do
    case Map.get(st.objects, req.object_key) do
      nil ->
        trace(st, "op=#{req.operation} key=#{inspect(req.object_key)} -> OBJECT_NOT_EXIST")
        {:system_exception, &CDR.enc_system_exception(&1, @object_not_exist), st}

      obj ->
        dispatch_op(req, obj, st)
    end
  end

  defp dispatch_op(%{operation: op} = req, obj, st) do
    trace(st, "op=#{op} key=#{inspect(req.object_key)} dev=#{obj.name}")
    mod = obj.mod
    ds = obj.state

    case op do
      "ping" ->
        {:ok, & &1, st}

      "_get_name" ->
        {:ok, &CDR.enc_string(&1, mod.name(ds)), st}

      "_get_state" ->
        {:ok, &CDR.enc_ulong(&1, DevState.code(mod.dev_state(ds))), st}

      "_get_status" ->
        {:ok, &CDR.enc_string(&1, status(mod, ds)), st}

      "_get_adm_name" ->
        {:ok, &CDR.enc_string(&1, "dserver/#{st.server_id}"), st}

      "info" ->
        {:ok, &encode_dev_info(&1, obj, st), st}

      # command_inout (v1), command_inout_2 (+DevSource), command_inout_4
      # (+DevSource +ClntIdent). The trailing params follow argin in the request,
      # and the reply is just the argout Any, so one handler covers all three.
      op when op in ["command_inout", "command_inout_2", "command_inout_4"] ->
        dispatch_command(req, obj, st)

      "command_list_query_2" ->
        {:ok, &CDR.enc_dev_cmd_info_2_seq(&1, device_commands(obj)), st}

      "command_query_2" ->
        dispatch_command_query(req, obj, st)

      "read_attributes_5" ->
        dispatch_read_attributes(req, obj, st)

      "write_attributes_4" ->
        dispatch_write_attributes(req, obj, st)

      "get_attribute_config_5" ->
        dispatch_get_attribute_config(req, obj, st, &CDR.enc_attribute_config_5_seq/2)

      # Device_2 config (Jive's event tab uses this). Same data, flatter struct.
      "get_attribute_config_2" ->
        dispatch_get_attribute_config(req, obj, st, &CDR.enc_attribute_config_2_seq/2)

      # Device_5::get_pipe_config_5 -> PipeConfigList. We don't serve pipes, so
      # (like a pipe-less cppTango device queried with "All pipes") reply with an
      # empty sequence<PipeConfig> rather than a CORBA BAD_OPERATION.
      "get_pipe_config_5" ->
        {:ok, &CDR.enc_ulong(&1, 0), st}

      # CORBA standard operations a stock ORB uses to validate the reference.
      "_is_a" ->
        {:ok, &encode_is_a(&1, req, obj), st}

      "_non_existent" ->
        {:ok, &CDR.enc_boolean(&1, false), st}

      _ ->
        trace(st, "op=#{op} dev=#{obj.name} -> BAD_OPERATION (unimplemented)")
        {:system_exception, &CDR.enc_system_exception(&1, @bad_operation), st}
    end
  end

  defp trace(%{trace: true}, msg), do: IO.puts(:stderr, "[tango] " <> msg)
  defp trace(_st, _msg), do: :ok

  # CORBA Object::_is_a(string repository_id) -> boolean. We are a Tango Device.
  defp encode_is_a(acc, req, obj) do
    {repo_id, _o} = CDR.dec_string(req.args, req.args_offset, req.order)
    supported = [obj.type_id, "IDL:Tango/Device:1.0", "IDL:omg.org/CORBA/Object:1.0"]
    CDR.enc_boolean(acc, repo_id in supported)
  end

  # Tango Device::info() -> DevInfo{dev_class, server_id, server_host, server_version, doc_url}.
  defp encode_dev_info(acc, obj, st) do
    acc
    |> CDR.enc_string(obj.dev_class)
    |> CDR.enc_string(st.server_id)
    |> CDR.enc_string(st.host)
    |> CDR.enc_long(st.server_version)
    |> CDR.enc_string(st.doc_url)
  end

  defp dispatch_command(req, obj, st) do
    {command, o} = CDR.dec_string(req.args, req.args_offset, req.order)
    {{_tc, argin}, _o} = CDR.dec_any(req.args, o, req.order)

    cond do
      String.downcase(command) == "zmqeventsubscriptionchange" ->
        dispatch_zmq_subscription(argin, st)

      true ->
        dispatch_known_command(command, argin, req, obj, st)
    end
  end

  defp dispatch_known_command(command, argin, req, obj, st) do
    case builtin_command(command, obj) do
      {:ok, argout} -> {:ok, &encode_argout(&1, argout), st}
      :not_builtin -> dispatch_user_command(command, argin, req, obj, st)
    end
  end

  # State/Status/Init resolve from the device's own state, mirroring the
  # built-in commands/attributes cppTango serves on every device.
  defp builtin_command(command, obj) do
    case String.downcase(command) do
      "state" -> {:ok, {:dev_state, DevState.code(obj.mod.dev_state(obj.state))}}
      "status" -> {:ok, status(obj.mod, obj.state)}
      "init" -> {:ok, nil}
      _ -> :not_builtin
    end
  end

  defp dispatch_user_command(command, argin, req, obj, st) do
    if function_exported?(obj.mod, :command_inout, 3) do
      case obj.mod.command_inout(command, argin, obj.state) do
        {:ok, argout, ds} ->
          {:ok, &encode_argout(&1, argout), put_object_state(st, req.object_key, ds)}

        {:error, %Tango.DevFailed{} = failure, ds} ->
          {:user_exception, &CDR.enc_dev_failed_exception(&1, failure),
           put_object_state(st, req.object_key, ds)}
      end
    else
      {:user_exception, &CDR.enc_dev_failed_exception(&1, command_not_found(command)), st}
    end
  end

  defp put_object_state(st, key, ds) do
    %{st | objects: Map.update!(st.objects, key, &%{&1 | state: ds})}
  end

  # ---- ZMQ events (ZmqEventSubscriptionChange + PUB sockets) -------------

  # cppTango DServer::zmq_event_subscription_change. argin is a DevVarStringArray
  # [device, attr/pipe, action, event_type, <tango lib release>, ...]. We lazily
  # start the PUB sockets, then return the DevVarLongStringArray rendezvous our
  # own Tango.EventSubscription.from_reply/2 parses.
  defp dispatch_zmq_subscription(argin, st) do
    names = subscription_argin(argin)
    st = ensure_events(st)

    case {st.events, names} do
      {nil, _} ->
        {:user_exception, &CDR.enc_dev_failed_exception(&1, events_unavailable()), st}

      {ev, [device, attribute, _action, event_type | _]} ->
        topic = event_topic(st.fqdn_prefix, device, attribute, idl_event_type(event_type))
        reply = subscription_reply(ev, topic, channel_name(st))
        {:ok, &encode_argout(&1, {:dev_var_long_string_array, reply}), st}

      {_ev, _bad} ->
        {:user_exception, &CDR.enc_dev_failed_exception(&1, subscription_args_error()), st}
    end
  end

  defp subscription_argin(%{value: list}) when is_list(list), do: list
  defp subscription_argin(list) when is_list(list), do: list
  defp subscription_argin(_), do: []

  # cppTango sends "idl5_change" (idl prefix) to IDL>=5 clients for the data
  # events; the prefix-less form is the legacy name. We use the modern form.
  defp idl_event_type("idl" <> _ = e), do: e
  defp idl_event_type(event), do: "idl5_" <> event

  # event topic: <fqdn><device_lower>/<attr_lower>.<event_type>  (cppTango
  # ZmqEventSupplier::create_full_event_name).
  defp event_topic(fqdn, device, attribute, event_type) do
    String.downcase("#{fqdn}#{device}/#{attribute}.#{event_type}")
  end

  defp heartbeat_topic(fqdn, server_id) do
    String.downcase("#{fqdn}dserver/#{server_id}.heartbeat")
  end

  defp channel_name(st), do: String.downcase("#{st.fqdn_prefix}dserver/#{st.server_id}")

  # DevVarLongStringArray reply (cppTango DServer_event.cpp:1047-1126).
  defp subscription_reply(ev, event_topic, channel_name) do
    %{
      lvalue: [
        # tango lib release, device IDL version, sub HWM, mcast rate,
        # mcast recovery ivl, zmq release.
        1000,
        5,
        10_000,
        0,
        0,
        ev.zmq_release
      ],
      svalue: [ev.heartbeat_endpoint, ev.event_endpoint, event_topic, channel_name]
    }
  end

  # Lazily bind the two PUB sockets and start the heartbeat. chumak has no
  # ZMQ_LAST_ENDPOINT, so we pre-allocate a free TCP port with gen_tcp, then bind.
  defp ensure_events(%{events: ev} = st) when ev != nil, do: st

  defp ensure_events(st) do
    # chumak's socket supervisor starts on demand from :chumak.socket/1 (no
    # Application.ensure_all_started needed; it's only on the -pa code path). Any
    # failure (chumak absent, bind error) must not crash the device server.
    case start_event_sockets(st) do
      {:ok, ev} ->
        Process.send_after(self(), :heartbeat, st.heartbeat_ms)
        trace(st, "events started hb=#{ev.heartbeat_endpoint} ev=#{ev.event_endpoint}")
        %{st | events: ev}

      {:error, reason} ->
        trace(st, "events unavailable: #{inspect(reason)}")
        st
    end
  end

  defp start_event_sockets(st) do
    host = st.event_host
    {hb_pub, hb_port} = bind_pub(host)
    {ev_pub, ev_port} = bind_pub(host)

    {:ok,
     %{
       heartbeat_pub: hb_pub,
       event_pub: ev_pub,
       heartbeat_endpoint: "tcp://#{host}:#{hb_port}",
       event_endpoint: "tcp://#{host}:#{ev_port}",
       heartbeat_topic: heartbeat_topic(st.fqdn_prefix, st.server_id),
       zmq_release: 40_304,
       ctr: 0
     }}
  rescue
    e -> {:error, e}
  catch
    kind, reason -> {:error, {kind, reason}}
  end

  defp bind_pub(host) do
    port = free_tcp_port()
    {:ok, sock} = :chumak.socket(:pub)
    {:ok, _bind} = :chumak.bind(sock, :tcp, String.to_charlist(host), port)
    {sock, port}
  end

  defp free_tcp_port do
    {:ok, l} = :gen_tcp.listen(0, [:binary, ip: {0, 0, 0, 0}])
    {:ok, port} = :inet.port(l)
    :gen_tcp.close(l)
    port
  end

  defp events_unavailable do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_EventSupplierNotAvailable",
        severity: :ERR,
        desc: "ZMQ event transport (chumak) is not available on this node",
        origin: "Tango.DeviceServer"
      }
    ])
  end

  defp subscription_args_error do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_WrongNumberOfArgs",
        severity: :ERR,
        desc: "ZmqEventSubscriptionChange needs [device, attribute, action, event]",
        origin: "Tango.DeviceServer"
      }
    ])
  end

  # ---- command introspection ---------------------------------------------

  defp device_commands(obj) do
    declared =
      if function_exported?(obj.mod, :commands, 1), do: obj.mod.commands(obj.state), else: []

    declared ++ builtin_commands()
  end

  # State/Status/Init commands every Tango device exposes (cppTango adds these
  # automatically). Types: DEV_VOID=0, DEV_STRING=8, DEV_STATE=19.
  defp builtin_commands do
    [
      %{
        cmd_name: "State",
        level: :OPERATOR,
        in_type: 0,
        out_type: 19,
        in_type_desc: "none",
        out_type_desc: "Device state"
      },
      %{
        cmd_name: "Status",
        level: :OPERATOR,
        in_type: 0,
        out_type: 8,
        in_type_desc: "none",
        out_type_desc: "Device status"
      },
      %{
        cmd_name: "Init",
        level: :OPERATOR,
        in_type: 0,
        out_type: 0,
        in_type_desc: "none",
        out_type_desc: "none"
      }
    ]
  end

  defp dispatch_command_query(req, obj, st) do
    {name, _o} = CDR.dec_string(req.args, req.args_offset, req.order)

    case Enum.find(device_commands(obj), &(&1.cmd_name == name)) do
      nil ->
        {:user_exception, &CDR.enc_dev_failed_exception(&1, command_not_found(name)), st}

      cmd ->
        {:ok, &CDR.enc_dev_cmd_info_2(&1, cmd), st}
    end
  end

  # ---- attribute read / write --------------------------------------------

  defp dispatch_read_attributes(req, obj, st) do
    {names, _o} = CDR.dec_string_seq(req.args, req.args_offset, req.order)
    values = Enum.map(names, &read_one_attribute(obj, &1))
    {:ok, &CDR.enc_attribute_value_5_seq(&1, values), st}
  end

  defp read_one_attribute(obj, name) do
    case String.downcase(name) do
      "state" -> read_builtin_state(obj, name)
      "status" -> read_builtin_status(obj, name)
      _ -> read_declared_attribute(obj, name)
    end
  end

  # Built-in State attribute: DEVICE_STATE union carrier, DEV_STATE (19) type.
  defp read_builtin_state(obj, name) do
    code = Tango.DevState.code(obj.mod.dev_state(obj.state))

    attribute_value_5(name, {:ATT_DEV_STATE, code}, %{
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 19,
      r_dim: %{dim_x: 1, dim_y: 0}
    })
  end

  # Built-in Status attribute: a single DevString, DEV_STRING (8) type.
  defp read_builtin_status(obj, name) do
    attribute_value_5(name, {:ATT_STRING, [status(obj.mod, obj.state)]}, %{
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 8,
      r_dim: %{dim_x: 1, dim_y: 0}
    })
  end

  defp read_declared_attribute(obj, name) do
    spec = attribute_spec(obj, name)

    case read_attribute_value(obj, name) do
      {:ok, value} when spec != nil ->
        data_format = Map.get(spec, :data_format, :SCALAR)
        {list, dim_x, dim_y} = attr_payload(data_format, value)

        attribute_value_5(name, attr_union(spec.data_type, list), %{
          quality: :ATTR_VALID,
          data_format: data_format,
          # cppTango carries the Tango CmdArgType here (NOT the AttrValUnion
          # discriminator, which is encoded inside the union itself).
          data_type: CDR.cmd_arg_code(spec.data_type),
          r_dim: %{dim_x: dim_x, dim_y: dim_y}
        })

      other ->
        errors =
          case other do
            {:error, %Tango.DevFailed{errors: e}} -> e
            _ -> [unknown_attribute_error(name)]
          end

        attribute_value_5(name, {:ATT_NO_DATA, false}, %{
          quality: :ATTR_INVALID,
          data_format: :FMT_UNKNOWN,
          # Keep the configured CmdArgType when the attribute exists; DEV_VOID
          # (0) when the name is unknown.
          data_type: if(spec, do: CDR.cmd_arg_code(spec.data_type), else: 0),
          r_dim: %{dim_x: 0, dim_y: 0},
          err_list: errors
        })
    end
  end

  defp read_attribute_value(obj, name) do
    if function_exported?(obj.mod, :read_attribute, 2),
      do: obj.mod.read_attribute(name, obj.state),
      else: {:error, %Tango.DevFailed{}}
  end

  defp attribute_value_5(name, union, fields) do
    Map.merge(
      %{
        value: union,
        quality: :ATTR_VALID,
        data_format: :SCALAR,
        data_type: 5,
        time: now_timeval(),
        name: name,
        w_dim: %{dim_x: 0, dim_y: 0},
        err_list: []
      },
      Map.put(fields, :name, name)
    )
  end

  # ---- attribute configuration (get_attribute_config_5) ------------------

  # Device_5::get_attribute_config_5(in DevVarStringArray names) ->
  # AttributeConfigList_5. The special token "All attributes" (Tango AllAttr)
  # or an empty list requests every attribute; otherwise each requested name
  # must resolve or we raise DevFailed, exactly as cppTango does.
  @all_attr "All attributes"

  defp dispatch_get_attribute_config(req, obj, st, encode_seq) do
    {names, _o} = CDR.dec_string_seq(req.args, req.args_offset, req.order)
    specs = all_attribute_specs(obj)

    case resolve_config_specs(names, specs) do
      {:ok, wanted} ->
        configs = Enum.map(wanted, &Tango.AttrConfig.from_spec/1)
        {:ok, &encode_seq.(&1, configs), st}

      {:error, missing} ->
        {:user_exception, &CDR.enc_dev_failed_exception(&1, attr_not_found(missing)), st}
    end
  end

  defp resolve_config_specs(names, specs) do
    if names == [] or Enum.any?(names, &(&1 == @all_attr or &1 == @all_attr <> "_3")) do
      {:ok, specs}
    else
      Enum.reduce_while(names, {:ok, []}, fn name, {:ok, acc} ->
        case Enum.find(specs, &(String.downcase(&1.name) == String.downcase(name))) do
          nil -> {:halt, {:error, name}}
          spec -> {:cont, {:ok, [spec | acc]}}
        end
      end)
      |> case do
        {:ok, acc} -> {:ok, Enum.reverse(acc)}
        other -> other
      end
    end
  end

  # Device-declared attributes plus the State/Status attributes every Tango
  # device exposes (cppTango adds these automatically).
  defp all_attribute_specs(obj) do
    declared =
      if function_exported?(obj.mod, :attributes, 1),
        do: obj.mod.attributes(obj.state),
        else: []

    declared ++ builtin_attribute_specs()
  end

  defp builtin_attribute_specs do
    [
      %{name: "State", data_type: :dev_state, data_format: :SCALAR, writable: :READ},
      %{name: "Status", data_type: :dev_string, data_format: :SCALAR, writable: :READ}
    ]
  end

  defp attr_not_found(name) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_AttrNotFound",
        severity: :ERR,
        desc: "Attribute #{name} not found",
        origin: "Tango.DeviceServer"
      }
    ])
  end

  defp dispatch_write_attributes(req, _obj, st) do
    {attrs, _o} = CDR.dec_attribute_value_4_seq(req.args, req.args_offset, req.order)

    {st, errors} =
      attrs
      |> Enum.with_index()
      |> Enum.reduce({st, []}, fn {attr, idx}, {st, errors} ->
        write_one_attribute(attr, idx, st, req.object_key, errors)
      end)

    if errors == [] do
      {:ok, & &1, st}
    else
      {:user_exception,
       &CDR.enc_multi_dev_failed_exception(&1, %Tango.MultiDevFailed{errors: Enum.reverse(errors)}),
       st}
    end
  end

  defp write_one_attribute(attr, idx, st, key, errors) do
    obj = Map.fetch!(st.objects, key)
    value = unwrap_union_value(attr.value)

    cond do
      not function_exported?(obj.mod, :write_attribute, 3) ->
        {st, [named_error(attr.name, idx, unknown_attribute_error(attr.name)) | errors]}

      true ->
        case obj.mod.write_attribute(attr.name, value, obj.state) do
          {:ok, ds} ->
            {put_object_state(st, key, ds), errors}

          {:error, %Tango.DevFailed{errors: errs}, ds} ->
            {put_object_state(st, key, ds), [named_error_list(attr.name, idx, errs) | errors]}
        end
    end
  end

  defp unwrap_union_value(%{value: [single]}), do: single
  defp unwrap_union_value(%{value: list}), do: list
  defp unwrap_union_value(other), do: other

  # ---- attribute helpers -------------------------------------------------

  defp attribute_spec(obj, name) do
    if function_exported?(obj.mod, :attributes, 1) do
      Enum.find(obj.mod.attributes(obj.state), &(&1.name == name))
    end
  end

  defp attr_union(:dev_boolean, v), do: {:ATT_BOOL, v}
  defp attr_union(:dev_short, v), do: {:ATT_SHORT, v}
  defp attr_union(:dev_long, v), do: {:ATT_LONG, v}
  defp attr_union(:dev_long64, v), do: {:ATT_LONG64, v}
  defp attr_union(:dev_float, v), do: {:ATT_FLOAT, v}
  defp attr_union(:dev_double, v), do: {:ATT_DOUBLE, v}
  defp attr_union(:dev_uchar, v), do: {:ATT_UCHAR, v}
  defp attr_union(:dev_ushort, v), do: {:ATT_USHORT, v}
  defp attr_union(:dev_ulong, v), do: {:ATT_ULONG, v}
  defp attr_union(:dev_ulong64, v), do: {:ATT_ULONG64, v}
  defp attr_union(:dev_string, v), do: {:ATT_STRING, v}
  defp attr_union(:dev_encoded, v), do: {:ATT_ENCODED, v}
  # DevEnum reads as a short ordinal (cppTango carries enum values in the SHORT
  # union member; the DEV_ENUM CmdArgType in `data_type` plus enum_labels in the
  # config tell the client to render them as labels).
  defp attr_union(:dev_enum, v), do: {:ATT_SHORT, v}
  # A declared DevState attribute spectrum: ATT_STATE carries a sequence of state
  # codes (the scalar built-in State uses DEVICE_STATE instead).
  defp attr_union(:dev_state, v), do: {:ATT_STATE, v}

  # Map a device-returned attribute value onto the wire payload + dimensions for
  # its data format. SCALAR -> single element (dim_x=1); SPECTRUM -> a flat list
  # (dim_x=len); IMAGE -> a row-major flat list with dim_x (width) and dim_y
  # (height), accepting either nested rows or {flat, dim_x, dim_y} / a map.
  defp attr_payload(:IMAGE, value), do: image_payload(value)

  defp attr_payload(_scalar_or_spectrum, value) do
    list = List.wrap(value)
    {list, length(list), 0}
  end

  defp image_payload(%{data: data, dim_x: x, dim_y: y}) when is_list(data), do: {data, x, y}
  defp image_payload({data, x, y}) when is_list(data), do: {data, x, y}

  defp image_payload(rows) when is_list(rows) do
    dim_y = length(rows)
    dim_x = if dim_y > 0, do: length(hd(rows)), else: 0
    {List.flatten(rows), dim_x, dim_y}
  end

  defp now_timeval do
    %{tv_sec: System.os_time(:second), tv_usec: 0, tv_nsec: 0}
  end

  defp named_error(name, idx, %Tango.DevError{} = err) do
    %{name: name, index_in_call: idx, errors: [err]}
  end

  defp named_error_list(name, idx, errs) do
    %{name: name, index_in_call: idx, errors: errs}
  end

  defp unknown_attribute_error(name) do
    %Tango.DevError{
      reason: "API_AttrNotFound",
      severity: :ERR,
      desc: "Attribute #{name} not found",
      origin: "Tango.DeviceServer"
    }
  end

  # Mirror the client's input convention: nil = DevVoid, bare binary = DevString.
  defp encode_argout(acc, nil), do: CDR.enc_any_void(acc)
  defp encode_argout(acc, v) when is_binary(v), do: CDR.enc_any_string(acc, v)
  defp encode_argout(acc, v), do: CDR.enc_any(acc, v)

  defp command_not_found(command) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_CommandNotFound",
        severity: :ERR,
        desc: "Command #{command} not found",
        origin: "Tango.DeviceServer"
      }
    ])
  end

  defp status(mod, ds) do
    if function_exported?(mod, :status, 1) do
      mod.status(ds)
    else
      "The device is in #{mod.dev_state(ds)} state."
    end
  end
end
