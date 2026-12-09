defmodule Tango.Listener do
  @moduledoc """
  A Tango listener (phase 08): one `{Transport × Wire}` pairing serving the
  instance's device processes.

  It owns a `Tango.Transport` adapter (TCP/ThousandIsland by default), injects a
  `serve` loop that decodes each request with a `Tango.Wire` adapter (`GiopCdr` by
  default), routes the resulting `Tango.Op` through `Tango.Dispatch`, and encodes
  the `Tango.Reply`/`Tango.Fault` back. The device processes never know which
  transport or codec a request arrived on — so several listeners (classic
  GIOP/TCP, later gRPC, in-VM `Local`) can run at once over the same devices.

  With `stateful: true`, the wire owns the connection loop via `serve/2` and
  receives the instance's `:server_id` and callbacks for name resolution and
  dispatch.

  It also carries the main object's addressing metadata so `Tango.Server` can
  advertise a port / build an IOR without reaching into a device process.
  """
  use GenServer

  alias Tango.Dispatch

  @spec start_link(keyword()) :: GenServer.on_start()
  def start_link(opts) do
    GenServer.start_link(__MODULE__, opts, Keyword.take(opts, [:name]))
  end

  @doc "Addressing info for the server instance: `%{host, port, object_key, type_id}`."
  @spec info(GenServer.server()) :: map()
  def info(server), do: GenServer.call(server, :info)

  @doc false
  def live_info(server), do: GenServer.call(server, :live_info)

  @impl true
  def init(opts) do
    Process.flag(:trap_exit, true)
    registry = Keyword.fetch!(opts, :registry)
    wire = Keyword.get(opts, :wire, Tango.Wire.GiopCdr)
    transport = Keyword.get(opts, :transport, Tango.Transport.Tcp)
    ip = Keyword.get(opts, :ip, {127, 0, 0, 1})

    serve = connection_handler(opts, registry, wire)

    transport_opts =
      [ip: ip, port: Keyword.get(opts, :port, 0), serve: serve] ++
        Keyword.take(opts, [:cert, :key])

    {:ok, transport_ref} = transport.start_link(transport_opts)

    %{port: port} = transport.endpoint(transport_ref)

    {:ok,
     %{
       transport: transport,
       transport_ref: transport_ref,
       host: ip |> :inet.ntoa() |> to_string(),
       port: port,
       object_key: Keyword.fetch!(opts, :object_key),
       type_id: Keyword.fetch!(opts, :type_id)
     }}
  end

  @impl true
  def handle_call(:info, _from, st) do
    {:reply, %{host: st.host, port: st.port, object_key: st.object_key, type_id: st.type_id}, st}
  end

  def handle_call(:live_info, from, st) do
    if Process.alive?(st.transport_ref), do: handle_call(:info, from, st), else: {:reply, nil, st}
  end

  # Follow the acceptor's lifecycle; the child spec determines whether we restart.
  @impl true
  def handle_info({:EXIT, ref, reason}, %{transport_ref: ref} = st), do: {:stop, reason, st}
  def handle_info({:EXIT, _pid, _reason}, st), do: {:noreply, st}
  def handle_info(_msg, st), do: {:noreply, st}

  @impl true
  def terminate(_reason, st), do: st.transport.stop(st.transport_ref)

  defp connection_handler(opts, registry, wire) do
    if Keyword.get(opts, :stateful, false) do
      session = %{
        server_id: Keyword.fetch!(opts, :server_id),
        resolve: &resolve_device(registry, &1),
        dispatch: &Dispatch.dispatch(registry, &1)
      }

      fn conn -> wire.serve(conn, session) end
    else
      fn conn -> serve(conn, registry, wire) end
    end
  end

  defp resolve_device(registry, name) do
    canonical = String.downcase(name)

    with {:ok, objects} <- Tango.Device.Server.registered_objects(registry),
         [{key, _}] <-
           Enum.filter(objects, fn {_key, meta} -> String.downcase(meta.name) == canonical end) do
      {:ok, key}
    else
      _ -> {:error, "DeviceNotHosted"}
    end
  end

  # The per-connection serve loop the transport drives: read one request via the
  # wire adapter, dispatch the decoded op, encode the reply back. Loops until the
  # peer closes (or a framing error), keeping the connection open between calls.
  defp serve(conn, registry, wire) do
    case wire.read(conn.recv) do
      {:ok, ref, op} ->
        reply = Dispatch.dispatch(registry, op)

        case wire.encode_reply(ref, reply) do
          :noreply -> :ok
          iodata -> conn.send.(iodata)
        end

        serve(conn, registry, wire)

      {:error, _reason} ->
        :ok
    end
  end
end
