defmodule Tango.Server do
  @moduledoc """
  The phase-08 device-server instance — the OTP-native replacement for the
  legacy `Tango.DeviceServer` monolith (which stays frozen as the reference
  oracle; see `docs/08-beam-me-up.md`).

  `start_link/1` boots one supervised tree per server instance:

      Tango.Server.Supervisor                 (this supervisor)
      ├── Registry (devices, :unique)         object_key -> device pid
      ├── Tango.EventBus (:duplicate)          topic -> subscribers (off call path)
      ├── Registry (pollers, :unique)          {device,type,attr} -> poller pid
      ├── Tango.Device.Supervisor              per-device processes
      │     ├── Tango.Device.Server (main…)    one or many application devices
      │     └── Tango.Device.Server (dserver/<srv>)   admin device
      ├── Tango.Polling.Supervisor             DynamicSupervisor of Tango.Attr.Poller
      ├── Tango.Event.ZmqBridge                ZMQ PUB sockets + heartbeat
      ├── Tango.Listener {Tcp, GiopCdr}        GIOP/IIOP -> Tango.Dispatch
      └── Tango.Listener {Local, Term}         in-VM clients (only if local: true)

  The application device and the admin device each run as their own
  `Tango.Device.Server` (the `BY_DEVICE` topology). Options mirror the legacy
  server so the same `Tango.DeviceProxy` tests can be pointed at this tree:

      {:ok, sup} =
        Tango.Server.start_link(
          device: MyDevice,
          device_args: [name: "sys/elixir/1"],
          object_key: "elixir/dev"
        )

      port = Tango.Server.port(sup)

  Host several application devices in one instance (BY_DEVICE) with `devices:`, a
  list of per-device option keywords; the first is the one the listeners advertise:

      Tango.Server.start_link(
        devices: [
          [device: Motor, device_args: [name: "motor/1"], object_key: "motor/1"],
          [device: Psu,   device_args: [name: "psu/1"],   object_key: "psu/1"]
        ]
      )
  """
  use Supervisor

  @doc "Start a server instance. See the module doc for options (legacy-compatible)."
  @spec start_link(keyword()) :: Supervisor.on_start()
  def start_link(opts) do
    Supervisor.start_link(__MODULE__, opts)
  end

  @doc "The TCP port the instance is listening on."
  @spec port(Supervisor.supervisor()) :: :inet.port_number()
  def port(sup), do: listener_info(sup, :tcp).port

  @doc """
  The in-VM `{Local, Term}` listener handle, for `Tango.LocalClient.connect/1`.
  Only present when the instance was started with `local: true`; it serves the
  *same* device processes as the TCP listener (B1.5 — proving the wire seam).
  """
  @spec local_endpoint(Supervisor.supervisor()) :: pid()
  def local_endpoint(sup), do: listener_info(sup, :local).port

  @doc "The main object key clients address (the corbaloc/IOR key)."
  @spec object_key(Supervisor.supervisor()) :: binary()
  def object_key(sup), do: listener_info(sup, :tcp).object_key

  @doc """
  A stringified IOR advertising the main device. `host`/`type_id` default to the
  listen address and the main object's type id.
  """
  @spec ior(Supervisor.supervisor(), keyword()) :: binary()
  def ior(sup, opts \\ []) do
    info = listener_info(sup, :tcp)
    host = Keyword.get(opts, :host, info.host)
    type_id = Keyword.get(opts, :type_id, info.type_id)

    type_id
    |> Tango.IOR.build(host, info.port, info.object_key)
    |> Tango.IOR.encode()
  end

  # ---- Supervisor --------------------------------------------------------

  @impl true
  def init(opts) do
    inst = System.unique_integer([:positive])
    registry = Module.concat([Tango.Server.Registry, "I#{inst}"])
    eventbus = Module.concat([Tango.Server.EventBus, "I#{inst}"])
    poll_registry = Module.concat([Tango.Server.PollRegistry, "I#{inst}"])
    poll_sup = Module.concat([Tango.Server.PollSup, "I#{inst}"])
    zmq_bridge = Module.concat([Tango.Server.ZmqBridge, "I#{inst}"])

    ip = Keyword.get(opts, :ip, {127, 0, 0, 1})
    host = ip |> :inet.ntoa() |> to_string()
    server_id = Keyword.get(opts, :server, "ElixirServer/test")
    default_class = Keyword.get(opts, :class, "ElixirDevice")
    default_type_id = Keyword.get(opts, :type_id, "IDL:Tango/Device_5:1.0")
    fqdn_prefix = Keyword.get(opts, :fqdn_prefix, default_fqdn_prefix(opts))

    # One or many application devices (BY_DEVICE): each becomes its own supervised
    # `Tango.Device.Server`. The first is the one the listeners advertise (port/IOR).
    devices = normalize_devices(opts, default_type_id, default_class)
    main = hd(devices)
    main_key = Keyword.fetch!(main, :object_key)
    main_type_id = Keyword.fetch!(main, :type_id)

    ctx = %{
      server_id: server_id,
      host: host,
      server_version: Keyword.get(opts, :server_version, 5),
      doc_url: Keyword.get(opts, :doc_url, "")
    }

    # Join the process-global instance registry (B5) so `Tango.Observe` / the
    # dashboard can enumerate live instances. Registers *this* supervisor pid, so
    # the entry auto-clears when the instance stops; a no-op if the app (and thus
    # `Tango.Instances`) isn't running, keeping `Tango.Server` usable standalone.
    register_instance(%{device_registry: registry, poll_registry: poll_registry, server_id: server_id})

    # Polling/event handles (B3): the admin device drives pollers + the ZMQ bridge
    # through these; events flow Poller -> EventBus -> ZmqBridge, off the call path.
    pcfg = %{
      registry: registry,
      eventbus: eventbus,
      poll_registry: poll_registry,
      poll_sup: poll_sup,
      fqdn_prefix: fqdn_prefix,
      default_period_ms: Keyword.get(opts, :poll_period_ms, 1000),
      read_timeout_ms: Keyword.get(opts, :poll_read_timeout_ms, 5_000),
      max_in_flight: Keyword.get(opts, :poll_max_in_flight, 1)
    }

    source = Keyword.get(opts, :polling_source, Tango.Polling.Source.Declared)

    source_ctx = %{
      device_entries: devices,
      tango_host: Keyword.get(opts, :tango_host) || System.get_env("TANGO_HOST")
    }

    polled_objects = source.polled_objects(source_ctx)

    device_specs =
      Enum.map(devices, &device_child(registry, ctx, &1)) ++
        admin_children(opts, registry, ctx, server_id, pcfg, zmq_bridge)

    listener_opts = [registry: registry, object_key: main_key, type_id: main_type_id]

    listeners =
      [
        listener_child(
          :tcp,
          Tango.Transport.Tcp,
          Tango.Wire.GiopCdr,
          [ip: ip, port: Keyword.get(opts, :port, 0)] ++ listener_opts
        )
      ] ++ local_listeners(opts, listener_opts)

    children =
      [
        Supervisor.child_spec({Registry, keys: :unique, name: registry}, id: {Registry, :devices}),
        Supervisor.child_spec(Tango.EventBus.child_spec(eventbus), id: {Registry, :eventbus}),
        Supervisor.child_spec({Registry, keys: :unique, name: poll_registry},
          id: {Registry, :poll}
        ),
        {Tango.Device.Supervisor, device_specs},
        {Tango.Polling.Supervisor, name: poll_sup},
        zmq_bridge_child(zmq_bridge, eventbus, fqdn_prefix, server_id, opts)
      ] ++ polling_boot(pcfg, polled_objects) ++ listeners

    # rest_for_one: the registries come up first (devices register into them); if one
    # ever dies, the device/polling/event layers and listeners restart behind it.
    Supervisor.init(children, strategy: :rest_for_one)
  end

  defp register_instance(meta) do
    if Process.whereis(Tango.Instances), do: Registry.register(Tango.Instances, :servers, meta)
    :ok
  end

  defp zmq_bridge_child(name, eventbus, fqdn_prefix, server_id, opts) do
    {Tango.Event.ZmqBridge,
     name: name,
     eventbus: eventbus,
     fqdn_prefix: fqdn_prefix,
     server_id: server_id,
     event_host: Keyword.get(opts, :event_host, System.get_env("ADVERTISE_HOST") || "127.0.0.1"),
     heartbeat_ms: Keyword.get(opts, :heartbeat_ms, 1000)}
  end

  # A transient boot task that starts the pollers the source declares (the in-process
  # equivalent of cppTango reading `polled_attr` at startup). No-op when empty.
  defp polling_boot(_pcfg, []), do: []

  defp polling_boot(pcfg, polled_objects) do
    [
      %{
        id: Tango.Polling.Boot,
        start: {Task, :start_link, [fn -> Tango.Polling.configure(pcfg, polled_objects) end]},
        restart: :temporary
      }
    ]
  end

  # Topic prefix cppTango derives from TANGO_HOST; only self-consistency matters,
  # since a subscriber filters on exactly the topic we return.
  defp default_fqdn_prefix(opts) do
    case Keyword.get(opts, :tango_host) || System.get_env("TANGO_HOST") do
      nil -> "tango://127.0.0.1:10000/"
      tango_host -> "tango://#{tango_host}/"
    end
  end

  # An optional in-VM {Local, Term} listener over the *same* device processes, so a
  # `Tango.LocalClient` can call them with no bytes on a socket (phase 08, B1.5).
  defp local_listeners(opts, listener_opts) do
    if Keyword.get(opts, :local, false) do
      [listener_child(:local, Tango.Transport.Local, Tango.Wire.Term, listener_opts)]
    else
      []
    end
  end

  defp listener_child(tag, transport, wire, opts) do
    %{
      id: {Tango.Listener, tag},
      start: {Tango.Listener, :start_link, [[transport: transport, wire: wire] ++ opts]},
      type: :worker
    }
  end

  # Normalize to a list of per-device option keywords. `devices: [[device:, …], …]`
  # hosts several application devices in one instance; the singular `device:` form
  # (legacy-compatible) is just a one-element list.
  defp normalize_devices(opts, default_type_id, default_class) do
    case Keyword.get(opts, :devices) do
      nil ->
        [device_entry(opts, opts, default_type_id, default_class)]

      list when is_list(list) ->
        Enum.map(list, &device_entry(&1, opts, default_type_id, default_class))
    end
  end

  defp device_entry(entry, opts, default_type_id, default_class) do
    [
      device: Keyword.fetch!(entry, :device),
      device_args: Keyword.get(entry, :device_args, []),
      object_key:
        Keyword.get(entry, :object_key) || Keyword.get(opts, :object_key, "Tango/Device"),
      type_id: Keyword.get(entry, :type_id, default_type_id),
      dev_class: Keyword.get(entry, :class, default_class)
    ]
  end

  # The built-in dserver/<Server>/<instance> admin device (unless disabled). It
  # reports the live device list from the Registry, so there is no need to
  # instantiate the application device here just to learn its name.
  defp admin_children(opts, registry, ctx, server_id, pcfg, zmq_bridge) do
    if Keyword.get(opts, :admin, true) do
      admin_opts = [
        device: Tango.Server.Admin,
        device_args: [
          name: "dserver/" <> server_id,
          server_id: server_id,
          registry: registry,
          pcfg: pcfg,
          zmq_bridge: zmq_bridge
        ],
        object_key: Keyword.get(opts, :admin_object_key, "dserver"),
        # Advertise the modern interface so stock clients use the versioned ops.
        type_id: "IDL:Tango/Device_5:1.0",
        dev_class: "DServer",
        role: :admin
      ]

      [device_child(registry, ctx, admin_opts)]
    else
      []
    end
  end

  defp device_child(registry, ctx, device_opts) do
    # `:role` defaults to `:device` in Tango.Device.Server; the admin passes :admin.
    Tango.Device.Server.child_spec([registry: registry, ctx: ctx] ++ device_opts)
  end

  defp listener_info(sup, tag) do
    {_id, pid, _type, _modules} =
      sup
      |> Supervisor.which_children()
      |> List.keyfind({Tango.Listener, tag}, 0)

    Tango.Listener.info(pid)
  end
end
