defmodule TangoGleam.Server.EventPublisher do
  @moduledoc false
  use GenServer

  # These are loaded only by an event-enabled deployment.
  @compile {:no_warn_undefined, [:chumak, Tango.Event]}

  alias Tango.Event.Topic

  @host "127.0.0.1"
  @heartbeat_ms 1_000
  @subscriber_hwm 1_000
  @tango_release 1034
  @zmq_release 435

  def start(tango_host, server_id) do
    with true <- Code.ensure_loaded?(Tango.Event),
         true <- Regex.match?(~r/\A[A-Za-z0-9._-]+:[0-9]{1,5}\z/, tango_host),
         {:ok, _} <- Application.ensure_all_started(:chumak),
         {:ok, pid} <- GenServer.start(__MODULE__, {self(), tango_host, server_id}) do
      {:ok, pid}
    else
      false ->
        {:error,
         {:startup_failed,
          "event support requires the ZMQ runtime and a host:port Tango Database address"}}

      {:error, reason} ->
        {:error, {:startup_failed, "could not start Tango events: #{inspect(reason)}"}}
    end
  end

  def stop(publisher) do
    stop_process(publisher, :normal)
    nil
  end

  def attach(publisher, device, attrs),
    do: GenServer.call(publisher, {:attach, self(), device, attrs})

  def negotiate(publisher, args) do
    GenServer.call(publisher, {:negotiate, args}, 1_000)
  catch
    :exit, _ -> failure("API_EventSystemFailed", "The change-event publisher is unavailable")
  end

  def publish(publisher, device, samples),
    do: GenServer.cast(publisher, {:publish, device, samples})

  @impl true
  def init({owner, tango_host, server_id}) do
    Process.set_label("Tango change-event publisher")
    Process.flag(:trap_exit, true)
    owner_ref = Process.monitor(owner)
    prefix = "tango://#{String.downcase(tango_host)}/"

    case open_sockets() do
      {:ok, heartbeat, event} ->
        Process.send_after(self(), :heartbeat, @heartbeat_ms)

        {:ok,
         %{
           owner: owner_ref,
           prefix: prefix,
           channel: Topic.channel(prefix, server_id),
           heartbeat: heartbeat,
           event: event,
           devices: %{},
           counters: %{}
         }}

      {:error, reason} ->
        {:stop, {:shutdown, reason}}
    end
  end

  @impl true
  def handle_call({:attach, pid, device, attrs}, _, st) do
    if Map.has_key?(st.devices, device) do
      {:reply, {:error, {:invalid_config, "event device #{device} is already attached"}}, st}
    else
      data = %{attrs: attrs, ref: Process.monitor(pid)}
      {:reply, :ok, put_in(st.devices[device], data)}
    end
  end

  def handle_call({:negotiate, ["info"]}, _, st) do
    {:reply,
     {:ok,
      {:long_string_array, [@tango_release],
       ["Heartbeat: " <> st.heartbeat.endpoint, "Event: " <> st.event.endpoint]}}, st}
  end

  def handle_call({:negotiate, [device, attr, action, kind | _]}, _, st)
      when action in ["subscribe", "unsubscribe"] and kind in ["change", "idl5_change"] do
    device = String.downcase(device)
    attr = String.downcase(attr)

    case st.devices do
      %{^device => %{attrs: attrs}} when is_map_key(attrs, attr) ->
        topic = topic(st, device, attr)

        reply =
          {:long_string_array, [@tango_release, 5, @subscriber_hwm, 81_920, 20_000, @zmq_release],
           [st.heartbeat.endpoint, st.event.endpoint, topic, st.channel]}

        # cppTango starts at zero on the receiver; a first event numbered zero is dropped.
        {:reply, {:ok, reply}, %{st | counters: Map.put_new(st.counters, topic, 1)}}

      _ ->
        {:reply,
         failure(
           "API_AttributePollingNotStarted",
           "No manual change events for #{device}/#{attr}"
         ), st}
    end
  end

  def handle_call({:negotiate, _}, _, st) do
    {:reply, failure("API_NotSupported", "Only manual change events are supported"), st}
  end

  @impl true
  def handle_cast({:publish, device, samples}, st) do
    counters =
      Enum.reduce(samples, st.counters, fn sample, counters ->
        key = topic(st, device, sample.name)

        case Map.fetch(counters, key) do
          {:ok, sequence} ->
            frames = Tango.Event.encode_event(key, sequence, sample)
            # cppTango leaves one alignment word on the wire for attribute events.
            [name, order, call, <<_::binary-size(4), body::binary>>] = frames
            :chumak.send_multipart(st.event.pid, [name, order, call, body])
            Map.put(counters, key, rem(sequence + 1, 4_294_967_296))

          :error ->
            counters
        end
      end)

    {:noreply, %{st | counters: counters}}
  end

  @impl true
  def handle_info(:heartbeat, st) do
    :chumak.send_multipart(
      st.heartbeat.pid,
      Tango.Event.encode_heartbeat(st.channel <> ".heartbeat")
    )

    Process.send_after(self(), :heartbeat, @heartbeat_ms)
    {:noreply, st}
  end

  def handle_info({:EXIT, pid, reason}, st) when pid in [st.heartbeat.pid, st.event.pid],
    do: {:stop, {:shutdown, {:event_socket_closed, reason}}, st}

  def handle_info({:DOWN, ref, :process, _, _}, %{owner: ref} = st), do: {:stop, :normal, st}

  def handle_info({:DOWN, ref, :process, _, _}, st) do
    case Enum.find(st.devices, fn {_, info} -> info.ref == ref end) do
      {device, %{attrs: attrs}} ->
        keys = Enum.map(Map.keys(attrs), &topic(st, device, &1))

        {:noreply,
         %{st | devices: Map.delete(st.devices, device), counters: Map.drop(st.counters, keys)}}

      nil ->
        {:noreply, st}
    end
  end

  @impl true
  def terminate(_, st) do
    close(st.heartbeat.pid)
    close(st.event.pid)
  end

  defp open_sockets do
    with {:ok, heartbeat} <- open_socket(),
         {:ok, event} <- open_socket_or_close(heartbeat) do
      {:ok, heartbeat, event}
    end
  end

  defp open_socket_or_close(other) do
    case open_socket() do
      {:ok, _} = result ->
        result

      error ->
        close(other.pid)
        error
    end
  end

  defp open_socket do
    with {:ok, temporary} <- :gen_tcp.listen(0, ip: {127, 0, 0, 1}),
         {:ok, port} <- release_port(temporary),
         {:ok, pid} <- :chumak.socket(:pub) do
      case :chumak.bind(pid, :tcp, String.to_charlist(@host), port) do
        {:ok, _} ->
          {:ok, %{pid: pid, endpoint: "tcp://#{@host}:#{port}"}}

        error ->
          close(pid)
          error
      end
    end
  end

  defp release_port(socket) do
    result = :inet.port(socket)
    :gen_tcp.close(socket)
    result
  end

  # Chumak sockets trap exits, so a plain exit signal is not a synchronous stop.
  defp close(pid), do: stop_process(pid, :shutdown)

  defp stop_process(pid, reason) do
    GenServer.stop(pid, reason)
  catch
    :exit, {:noproc, _} -> :ok
  end

  defp topic(st, device, attr), do: Topic.event(st.prefix, device, attr, "idl5_change")
  defp failure(reason, message), do: {:error, {:failure, reason, message}}
end
