defmodule Tango.Transport.Local do
  @moduledoc """
  The in-VM transport adapter (phase 08, B1.5): connection-oriented byte movement
  over plain Erlang messages, no socket. Implements `Tango.Transport`.

  This is the trivial second transport that *forces the core to stay wire-neutral*
  from day one (the cheapest proof the `Tango.Transport`/`Tango.Wire` ports are
  real, not aspirational). A `Tango.Listener` parameterized `{Local, Term}` serves
  the very same device processes as the classic `{Tcp, GiopCdr}` stack — a
  `Tango.LocalClient` calls them in-VM with no bytes on a network.

  ## How a "connection" works

  `start_link/1` runs a tiny GenServer that owns the injected `serve` function; its
  `endpoint/1` advertises the listener pid as the reachable handle. A caller
  `connect/1`s that handle, and the listener spawns a per-connection process that
  runs `serve` once with a server-side byte handle. Bytes flow as Erlang messages:

      client --{:c2s, bytes}-->  connection process (runs serve / the wire decode)
      client <--{:s2c, pid, bytes}--  connection process (the encoded reply)

  Each side buffers those messages into the exact-`n` `recv` the `Tango.Transport`
  `conn` contract requires, so the unchanged `Tango.Listener` serve loop and any
  `Tango.Wire` adapter work over it identically to TCP. The connection process
  monitors its client and exits when the client does, so connections never leak.
  """
  @behaviour Tango.Transport
  use GenServer

  # ---- Tango.Transport ---------------------------------------------------

  @impl Tango.Transport
  def start_link(opts) do
    GenServer.start_link(__MODULE__, Keyword.fetch!(opts, :serve))
  end

  @impl Tango.Transport
  def endpoint(pid), do: %{ip: {127, 0, 0, 1}, port: pid}

  @impl Tango.Transport
  def stop(pid), do: GenServer.stop(pid)

  # ---- client API --------------------------------------------------------

  @doc """
  Open an in-VM connection to a `Local` listener (its `endpoint/1` handle). Returns
  `{:ok, conn}` where `conn` is a `Tango.Transport.conn` byte handle the client
  frames requests over (see `Tango.LocalClient`).
  """
  @spec connect(pid()) :: {:ok, Tango.Transport.conn()}
  def connect(listener), do: GenServer.call(listener, {:connect, self()})

  @doc "Close a client connection, ending its server-side serve loop."
  @spec disconnect(Tango.Transport.conn()) :: :ok
  def disconnect(%{conn_pid: conn_pid}) do
    send(conn_pid, :c2s_closed)
    :ok
  end

  # ---- GenServer ---------------------------------------------------------

  @impl GenServer
  def init(serve), do: {:ok, %{serve: serve}}

  @impl GenServer
  def handle_call({:connect, client}, _from, %{serve: serve} = st) do
    conn_pid = spawn(fn -> serve_connection(serve, client) end)

    client_conn = %{
      conn_pid: conn_pid,
      send: fn data ->
        send(conn_pid, {:c2s, IO.iodata_to_binary(data)})
        :ok
      end,
      recv: reader(fn -> pull_client(conn_pid) end)
    }

    {:reply, {:ok, client_conn}, st}
  end

  # The per-connection process: build the server-side byte handle and run serve
  # once (it loops over requests until the wire framing ends or the client closes).
  # Monitoring the client reaps this process when the client goes away.
  defp serve_connection(serve, client) do
    Process.monitor(client)

    conn = %{
      recv: reader(&pull_server/0),
      send: fn data ->
        send(client, {:s2c, self(), IO.iodata_to_binary(data)})
        :ok
      end
    }

    serve.(conn)
    send(client, {:s2c_closed, self()})
  end

  # ---- byte buffering ----------------------------------------------------

  # Turn a "pull one chunk" function into the exact-`n` recv the conn contract
  # wants, buffering the leftover in the process dictionary under a per-reader key
  # (so multiple connections in one process don't collide).
  defp reader(pull) do
    key = make_ref()

    fn
      0 -> {:ok, <<>>}
      n -> read_n(key, pull, n)
    end
  end

  defp read_n(key, pull, n) do
    case fill(Process.get(key, <<>>), n, pull) do
      {:ok, buf} ->
        <<chunk::binary-size(n), rest::binary>> = buf
        Process.put(key, rest)
        {:ok, chunk}

      :closed ->
        {:error, :closed}
    end
  end

  defp fill(buf, n, _pull) when byte_size(buf) >= n, do: {:ok, buf}

  defp fill(buf, n, pull) do
    case pull.() do
      {:ok, data} -> fill(buf <> data, n, pull)
      :closed -> :closed
    end
  end

  # Server side: bytes the client sent, or a close (client disconnect / death).
  defp pull_server do
    receive do
      {:c2s, data} -> {:ok, data}
      :c2s_closed -> :closed
      {:DOWN, _ref, :process, _pid, _reason} -> :closed
    end
  end

  # Client side: bytes from this connection's server process, or its close.
  defp pull_client(conn_pid) do
    receive do
      {:s2c, ^conn_pid, data} -> {:ok, data}
      {:s2c_closed, ^conn_pid} -> :closed
    end
  end
end
