defmodule TangoGleam.Server do
  @moduledoc false
  use GenServer

  alias Tango.{Fault, IOR}
  alias TangoGleam.Server.{Device, EventPublisher, Wire}

  @acceptors 8
  @type_id "IDL:Tango/Device_5:1.0"
  @host "127.0.0.1"
  @server_id "TangoGleam/local"

  def start(config, definition), do: start_device(config, definition, nil, nil)

  def start_event_publisher(tango_host), do: EventPublisher.start(tango_host, @server_id)

  def start_with_events(config, definition, publisher, attributes),
    do: start_device(config, definition, publisher, attributes)

  defp start_device({:config, name, class, port}, definition, publisher, attributes) do
    name = String.downcase(name)

    with :ok <- Device.validate(name, class, port, definition, attributes),
         {:ok, pid} <-
           GenServer.start(
             __MODULE__,
             {self(), name, class, port, definition, publisher, attributes}
           ) do
      {:ok, {pid, GenServer.call(pid, :port), name}}
    else
      {:error, {:invalid_config, _}} = error ->
        error

      {:error, {:shutdown, {:invalid_config, _} = error}} ->
        {:error, error}

      {:error, {:shutdown, {:listen_failed, reason}}} ->
        {:error, {:listen_failed, inspect(reason)}}

      {:error, reason} ->
        {:error, {:startup_failed, inspect(reason)}}
    end
  end

  def port({_, port, _}), do: port
  def server_id({_, _, _}), do: @server_id

  def ior({_, port, key}), do: IOR.build(@type_id, @host, port, key) |> IOR.encode()

  def stop({pid, _, _}) do
    GenServer.stop(pid)
    nil
  catch
    :exit, {:noproc, _} -> nil
  end

  def await_shutdown({pid, _, _}) do
    monitor = Process.monitor(pid)

    receive do
      {:DOWN, ^monitor, :process, ^pid, _} -> nil
    end
  end

  @impl true
  def init({owner, name, class, port, definition, publisher, attributes}) do
    Process.set_label("Tango device: #{name}")
    Process.flag(:trap_exit, true)
    monitor = Process.monitor(owner)

    options = [
      :binary,
      active: false,
      ip: {127, 0, 0, 1},
      reuseaddr: true,
      send_timeout: 5_000,
      send_timeout_close: true
    ]

    case :gen_tcp.listen(port, options) do
      {:ok, listener} ->
        {:ok, actual_port} = :inet.port(listener)
        context = %{server_id: @server_id, host: @host, server_version: 5, doc_url: ""}
        device = Device.new(name, class, @type_id, definition, context, attributes)

        case attach_events(publisher, name, device) do
          :ok ->
            workers = for _ <- 1..@acceptors, do: acceptor(listener, name)

            {:ok,
             %{
               monitor: monitor,
               key: name,
               device: device,
               listener: listener,
               workers: workers,
               port: actual_port,
               publisher: publisher
             }}

          {:error, reason} ->
            {:stop, {:shutdown, reason}}
        end

      {:error, reason} ->
        {:stop, {:shutdown, {:listen_failed, reason}}}
    end
  end

  @impl true
  def handle_call(:port, _, st), do: {:reply, st.port, st}

  def handle_call({:dispatch, op}, _, st) do
    {reply, device} = Device.dispatch(op, st.device)
    {samples, device} = Device.take_changes(device)
    st = %{st | device: device}

    case samples do
      [] -> {:reply, reply, st}
      _ -> {:reply, reply, st, {:continue, {:publish, samples}}}
    end
  rescue
    _ -> {:reply, Fault.system("IDL:omg.org/CORBA/INTERNAL:1.0"), st}
  end

  @impl true
  def handle_continue({:publish, samples}, st) do
    EventPublisher.publish(st.publisher, st.key, samples)
    {:noreply, st}
  end

  @impl true
  def handle_info({:DOWN, ref, :process, _, _}, %{monitor: ref} = st), do: {:stop, :normal, st}

  def handle_info({:EXIT, pid, _}, st) do
    if pid in st.workers do
      workers = [acceptor(st.listener, st.key) | List.delete(st.workers, pid)]
      {:noreply, %{st | workers: workers}}
    else
      {:noreply, st}
    end
  end

  @impl true
  def terminate(_, st) do
    :gen_tcp.close(st.listener)
    Enum.each(st.workers, &Process.exit(&1, :shutdown))
  end

  defp attach_events(nil, _, _), do: :ok

  defp attach_events(publisher, name, device) do
    EventPublisher.attach(publisher, name, Device.change_attributes(device))
  catch
    :exit, _ -> {:error, {:invalid_config, "event publisher is not available"}}
  end

  defp acceptor(listener, key) do
    device = self()
    spawn_link(fn -> accept(listener, device, key) end)
  end

  defp accept(listener, device, key) do
    case :gen_tcp.accept(listener) do
      {:ok, socket} ->
        serve_client(socket, device, key)
        accept(listener, device, key)

      {:error, :closed} ->
        :ok

      {:error, _} ->
        Process.sleep(100)
        accept(listener, device, key)
    end
  end

  defp serve_client(socket, device, key) do
    Wire.serve(socket, device, key)
  rescue
    # A malformed request or reply closes only this connection.
    _ -> :ok
  after
    :gen_tcp.close(socket)
  end
end
