defmodule Tango.Event.ZmqBridge do
  @moduledoc """
  The ZMQ event channel for one server instance (phase 08, B3) — the BEAM
  realization of cppTango's `ZmqEventSupplier`, now *its own process off the call
  path*. It is the first `EventChannel` adapter behind `Tango.EventBus`.

  Lazily (on the first subscription) it binds the two `chumak` PUB sockets — one
  heartbeat, one event — exactly as the legacy `Tango.DeviceServer` did, starts the
  heartbeat timer, and subscribes to the bus topics clients ask for. A
  `Tango.Attr.Poller` publishing a change event to the bus then lands here as an
  Erlang message, which this PUBs as the validated `Tango.Event` frames. The poller
  and the device know nothing about ZMQ.

  `subscribe/4` answers the admin device's `ZmqEventSubscriptionChange`: it ensures
  the sockets, subscribes the bus topic, and returns the `DevVarLongStringArray`
  rendezvous a client needs (`Tango.EventSubscription.from_reply/2` parses it).
  """
  use GenServer

  alias Tango.Event.Topic

  @zmq_release 40_304
  # cppTango `Util::get_tango_lib_release()` — the value its info/subscribe
  # rendezvous advertises as the server's Tango library release.
  @tango_lib_release 1000

  @spec start_link(keyword()) :: GenServer.on_start()
  def start_link(opts) do
    GenServer.start_link(__MODULE__, opts, name: Keyword.fetch!(opts, :name))
  end

  @doc """
  Ensure the event sockets, subscribe the bus topic for `device`/`attr`/`event_type`,
  and return `{:ok, %{lvalue, svalue}}` (the rendezvous) or `{:error, %DevFailed{}}`
  when the ZMQ transport is unavailable.
  """
  @spec subscribe(GenServer.server(), binary(), binary(), binary()) ::
          {:ok, map()} | {:error, Tango.DevFailed.t()}
  def subscribe(bridge, device, attr, event_type) do
    GenServer.call(bridge, {:subscribe, device, attr, event_type})
  end

  @doc """
  Answer the cppTango length-1 `["info"]` probe a client's `EventConsumer` sends
  *before* subscribing (to discover the event system). Ensures the sockets and
  returns the event-system info rendezvous (`DevVarLongStringArray`):
  `lvalue=[tango_lib_release]`, `svalue=["Heartbeat: <ep>", "Event: <ep>"]`
  (cppTango `DServer::zmq_event_subscription_change`).
  """
  @spec info(GenServer.server()) :: {:ok, map()} | {:error, Tango.DevFailed.t()}
  def info(bridge) do
    GenServer.call(bridge, :info)
  end

  @impl true
  def init(opts) do
    Process.flag(:trap_exit, true)

    {:ok,
     %{
       eventbus: Keyword.fetch!(opts, :eventbus),
       fqdn_prefix: Keyword.fetch!(opts, :fqdn_prefix),
       server_id: Keyword.fetch!(opts, :server_id),
       event_host:
         Keyword.get(opts, :event_host, System.get_env("ADVERTISE_HOST") || "127.0.0.1"),
       heartbeat_ms: Keyword.get(opts, :heartbeat_ms, 1000),
       sockets: nil,
       counters: %{}
     }}
  end

  @impl true
  def handle_call({:subscribe, device, attr, event_type}, _from, st) do
    st = ensure_sockets(st)

    case st.sockets do
      nil ->
        {:reply, {:error, events_unavailable()}, st}

      sock ->
        topic = Topic.event(st.fqdn_prefix, device, attr, Topic.idl_event_type(event_type))
        st = ensure_bus_sub(st, topic)
        {:reply, {:ok, subscription_reply(st, sock, topic)}, st}
    end
  end

  def handle_call(:info, _from, st) do
    st = ensure_sockets(st)

    case st.sockets do
      nil -> {:reply, {:error, events_unavailable()}, st}
      sock -> {:reply, {:ok, info_reply(sock)}, st}
    end
  end

  @impl true
  def handle_info({:tango_event, {:event, topic, av5}}, st) do
    {:noreply, publish(st, topic, &Tango.Event.encode_event(topic, &1, av5))}
  end

  def handle_info({:tango_event, {:error, topic, devfailed}}, st) do
    {:noreply, publish(st, topic, &Tango.Event.encode_error_event(topic, &1, devfailed))}
  end

  def handle_info(:heartbeat, %{sockets: nil} = st), do: {:noreply, st}

  def handle_info(:heartbeat, %{sockets: sock} = st) do
    :chumak.send_multipart(sock.heartbeat_pub, Tango.Event.encode_heartbeat(sock.heartbeat_topic))
    Process.send_after(self(), :heartbeat, st.heartbeat_ms)
    {:noreply, st}
  end

  def handle_info(_msg, st), do: {:noreply, st}

  @impl true
  def terminate(_reason, %{sockets: nil}), do: :ok

  def terminate(_reason, %{sockets: sock}) do
    # chumak sockets are gen_servers with no public stop; kill them.
    for pid <- [sock.heartbeat_pub, sock.event_pub], is_pid(pid), do: Process.exit(pid, :kill)
    :ok
  end

  # ---- lazy socket setup (ported from the legacy DeviceServer) ------------

  defp ensure_sockets(%{sockets: sock} = st) when sock != nil, do: st

  defp ensure_sockets(st) do
    case start_event_sockets(st) do
      {:ok, sock} ->
        Process.send_after(self(), :heartbeat, st.heartbeat_ms)
        %{st | sockets: sock}

      {:error, _reason} ->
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
       heartbeat_topic: Topic.heartbeat(st.fqdn_prefix, st.server_id)
     }}
  rescue
    e -> {:error, e}
  catch
    kind, reason -> {:error, {kind, reason}}
  end

  # chumak has no ZMQ_LAST_ENDPOINT; pre-allocate a free TCP port, then bind.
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

  defp ensure_bus_sub(st, topic) do
    if Map.has_key?(st.counters, topic) do
      st
    else
      Tango.EventBus.subscribe(st.eventbus, topic)
      # cppTango initializes each receiver counter to zero and drops a first event numbered zero.
      put_in(st.counters[topic], 1)
    end
  end

  defp publish(st, topic, encode) do
    case Map.fetch(st.counters, topic) do
      {:ok, ctr} ->
        :chumak.send_multipart(st.sockets.event_pub, encode.(ctr))
        put_in(st.counters[topic], rem(ctr + 1, 0x1_0000_0000))

      :error ->
        st
    end
  end

  # DevVarLongStringArray rendezvous (cppTango DServer_event.cpp:1047-1126).
  defp subscription_reply(st, sock, event_topic) do
    %{
      lvalue: [1000, 5, 10_000, 0, 0, @zmq_release],
      svalue: [
        sock.heartbeat_endpoint,
        sock.event_endpoint,
        event_topic,
        Topic.channel(st.fqdn_prefix, st.server_id)
      ]
    }
  end

  # cppTango "info" reply: lvalue=[tango_lib_release];
  # svalue=["Heartbeat: <ep>", "Event: <ep>"] (DServer::zmq_event_subscription_change).
  defp info_reply(sock) do
    %{
      lvalue: [@tango_lib_release],
      svalue: ["Heartbeat: " <> sock.heartbeat_endpoint, "Event: " <> sock.event_endpoint]
    }
  end

  defp events_unavailable do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_EventSupplierNotAvailable",
        severity: :ERR,
        desc: "ZMQ event transport (chumak) is not available on this node",
        origin: "Tango.Event.ZmqBridge"
      }
    ])
  end
end
