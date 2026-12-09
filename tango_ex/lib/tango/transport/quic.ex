defmodule Tango.Transport.Quic do
  @moduledoc """
  Loopback byte transport over one QUIC stream with the `tnp/1` ALPN.

  `start_link/1` takes `:cert` and `:key` PEM paths, `:ip` (only `127.0.0.1`),
  `:port` (default `0` for ephemeral), and the `:serve` callback. The listener
  belongs to the calling process. MsQuic may share a wildcard UDP socket;
  the effective QUIC listener address and admitted peers must be IPv4 loopback.
  The byte handle is valid only in its callback process and for its duration.
  An I/O error ends the exchange; a peer FIN closes only the receive direction.

  The consuming application must explicitly depend on `quicer` 0.4.12 with a
  working MsQuic NIF. Tango itself does not start quicer until this adapter is used.
  """

  @behaviour Tango.Transport
  use GenServer

  @compile {:no_warn_undefined, [:quicer, :quicer_nif]}

  @ip {127, 0, 0, 1}
  @alpn "tnp/1"
  @workers 4
  @timeout 5_000
  @close_timeout 1_000
  @window 65_536
  # MsQuic IMMEDIATE | FAIL_BLOCKED | SHUTDOWN_ON_FAIL and ABORT_SEND | ABORT_RECEIVE.
  @stream_start 0x07
  @stream_abort 0x06
  @send_sync 0x1000
  @settings %{
    alpn: [~c"tnp/1"],
    peer_unidi_stream_count: 0,
    migration_enabled: 0,
    datagram_receive_enabled: 0,
    server_resumption_level: 0,
    handshake_idle_timeout_ms: @timeout,
    idle_timeout_ms: 2 * @timeout,
    stream_recv_window_default: @window,
    conn_flow_control_window: @window,
    send_buffering_enabled: 0
  }

  @impl Tango.Transport
  def start_link(opts) do
    with true <- Keyword.keyword?(opts),
         {:ok, serve} when is_function(serve, 1) <- Keyword.fetch(opts, :serve) do
      start(opts, fn stream -> serve.(byte_handle(stream)) end, :linked)
    else
      false -> {:error, :badarg}
      _ -> {:error, {:invalid_option, :serve}}
    end
  end

  @impl Tango.Transport
  def endpoint(pid), do: GenServer.call(pid, :endpoint)

  @impl Tango.Transport
  def stop(pid), do: stop_listener(pid)

  @doc "Start an owner-monitored listener with a raw stream callback."
  def start_listener(opts, handler) when is_function(handler, 1) do
    if Keyword.keyword?(opts) do
      with {:ok, pid} <- start(opts, handler, :unlinked), do: {:ok, pid, endpoint(pid).port}
    else
      {:error, :badarg}
    end
  end

  def start_listener(_opts, _handler), do: {:error, :badarg}

  defp start(opts, handler, mode) do
    with {:ok, port} <- bind_port(Keyword.get(opts, :ip, @ip), Keyword.get(opts, :port, 0)),
         {:ok, cert} <- native_path(opts[:cert], :cert),
         {:ok, key} <- native_path(opts[:key], :key),
         :ok <- ensure_quicer() do
      args = {self(), port, cert, key, handler, mode}

      case mode do
        :linked -> GenServer.start_link(__MODULE__, args)
        :unlinked -> GenServer.start(__MODULE__, args)
      end
    end
  end

  defp bind_port(ip, _port) when ip != @ip, do: {:error, {:non_loopback_bind, ip}}
  defp bind_port(@ip, port) when port in 0..65_535, do: {:ok, port}
  defp bind_port(@ip, port), do: {:error, {:invalid_port, port}}

  defp byte_handle(stream) do
    %{recv: &recv(stream, &1), send: &__MODULE__.send(stream, &1)}
  end

  def stop_listener(handle) when is_pid(handle) do
    GenServer.stop(handle, :normal, @timeout + 2 * @close_timeout)
  catch
    :exit, :noproc -> :ok
    :exit, {:noproc, _} -> :ok
    :exit, reason -> {:error, reason}
  end

  def stop_listener(_handle), do: {:error, :badarg}

  def connect(port, ca, fun) when port in 1..65_535 and is_function(fun, 1) do
    with {:ok, ca} <- native_path(ca, :ca),
         {:ok, anchors} <- read_anchors(ca),
         :ok <- ensure_quicer(),
         opts =
           Map.merge(@settings, %{
             verify: :verify_peer,
             custom_verify: true,
             cacertfile: ca,
             peer_bidi_stream_count: 0
           }),
         {:ok, conn} <- :quicer.async_connect(@ip, port, opts) do
      run_connection(conn, fn -> open_client_stream(conn, anchors) end, fun)
    else
      error -> normalize_error(error)
    end
  end

  def connect(_port, _ca, _fun), do: {:error, :badarg}

  def recv(stream, n) when is_reference(stream) and is_integer(n) and n >= 0 do
    recv_exact(stream, n, deadline(), [])
  end

  def recv(_stream, _n), do: {:error, :badarg}

  def send(stream, data) when is_reference(stream) do
    case to_binary(data) do
      {:ok, bytes} -> send_chunks(stream, bytes, deadline())
      error -> error
    end
  end

  def send(_stream, _data), do: {:error, :badarg}

  @impl GenServer
  def init({owner, port, cert, key, handler, mode}) do
    Process.flag(:trap_exit, true)
    owner_ref = Process.monitor(owner)

    case :quicer.new_registration(~c"tango-quic", :quic_execution_profile_low_latency) do
      {:ok, reg} -> init_listener(reg, owner_ref, port, cert, key, handler, mode)
      error -> {:stop, normalize_error(error) |> elem(1)}
    end
  end

  defp init_listener(reg, owner_ref, requested_port, cert, key, handler, mode) do
    opts =
      Map.merge(@settings, %{
        certfile: cert,
        keyfile: key,
        allow_insecure: false,
        peer_bidi_stream_count: 1,
        quic_registration: reg
      })

    case :quicer.listen(~c"127.0.0.1:#{requested_port}", opts) do
      {:ok, listener} ->
        # Check the effective QUIC listener address, not just the input to listen/2.
        case :quicer.sockname(listener) do
          {:ok, {@ip, port}} when port in 1..65_535 and requested_port in [0, port] ->
            workers = Map.new(1..@workers, fn _ -> start_worker(listener, handler) end)

            state = %{
              listener: listener,
              reg: reg,
              owner: owner_ref,
              handler: handler,
              workers: workers,
              port: port,
              mode: mode
            }

            case await_workers(workers, deadline()) do
              :ok ->
                {:ok, state}

              {:error, reason} ->
                clean_listener(state)
                {:stop, reason}
            end

          other ->
            :quicer.close_listener(listener, @close_timeout)
            :quicer.close_registration(reg)
            {:stop, {:unexpected_listen_address, other}}
        end

      error ->
        :quicer.close_registration(reg)
        {:stop, normalize_error(error) |> elem(1)}
    end
  end

  @impl GenServer
  def handle_call(:endpoint, _from, state), do: {:reply, %{ip: @ip, port: state.port}, state}

  @impl GenServer
  def handle_info({:DOWN, ref, :process, _, _}, %{owner: ref} = state),
    do: {:stop, :normal, state}

  def handle_info({:DOWN, ref, :process, pid, reason}, state)
      when :erlang.map_get(pid, state.workers) == ref do
    workers = Map.delete(state.workers, pid)

    case reason do
      {:accept_failed, _} ->
        {:stop, reason, %{state | workers: workers}}

      _ ->
        {new_pid, new_ref} = start_worker(state.listener, state.handler)
        {:noreply, %{state | workers: Map.put(workers, new_pid, new_ref)}}
    end
  end

  def handle_info(_, state), do: {:noreply, state}

  @impl GenServer
  def terminate(reason, state),
    do: clean_listener(state, state.mode == :linked and reason == :normal)

  defp clean_listener(state, drain? \\ false) do
    :quicer.close_listener(state.listener, @close_timeout)

    workers =
      if drain? do
        # Idle workers leave their accept receive; those already serving can finish.
        for {pid, _ref} <- state.workers, do: Kernel.send(pid, :stop_accepting)
        drain_workers(state.workers, deadline())
      else
        state.workers
      end

    # This registration owns even new connections whose worker has not yet
    # completed the handshake or installed quicer's connection-owner monitor.
    :quicer.shutdown_registration(state.reg)
    for {pid, _ref} <- workers, do: Process.exit(pid, :kill)

    for {pid, ref} <- workers do
      receive do
        {:DOWN, ^ref, :process, ^pid, _} -> :ok
      end
    end

    :quicer.close_registration(state.reg)
  end

  defp drain_workers(workers, _deadline) when map_size(workers) == 0, do: workers

  defp drain_workers(workers, deadline) do
    receive do
      {:DOWN, ref, :process, pid, _} when :erlang.map_get(pid, workers) == ref ->
        drain_workers(Map.delete(workers, pid), deadline)
    after
      remaining(deadline) -> workers
    end
  end

  defp start_worker(listener, handler) do
    owner = self()
    :erlang.spawn_opt(fn -> accept_one(owner, listener, handler) end, [:link, :monitor])
  end

  defp await_workers(workers, _deadline) when map_size(workers) == 0, do: :ok

  defp await_workers(workers, deadline) do
    receive do
      {:accepting, pid} ->
        await_workers(Map.delete(workers, pid), deadline)

      {:accept_failed, pid, reason} when is_map_key(workers, pid) ->
        {:error, {:acceptor_start, reason}}
    after
      remaining(deadline) -> {:error, :acceptor_start_timeout}
    end
  end

  defp accept_one(owner, listener, handler) do
    case :quicer.async_accept(listener, %{}) do
      {:ok, ^listener} ->
        Kernel.send(owner, {:accepting, self()})

        receive do
          {:quic, :new_conn, conn, _} -> serve(conn, handler)
          :stop_accepting -> :ok
        end

      error ->
        Kernel.send(owner, {:accept_failed, self(), error})
        exit({:accept_failed, error})
    end
  end

  defp open_client_stream(conn, anchors) do
    deadline = deadline()

    with :ok <- await_certificate(conn, anchors, deadline),
         :ok <- await_handshake(conn, deadline),
         :ok <- verify_tls_version(conn) do
      :quicer.start_stream(conn, %{active: false, open_flag: 0, start_flag: @stream_start})
    end
  end

  defp open_server_stream(conn) do
    with {:ok, {@ip, _}} <- :quicer.sockname(conn),
         {:ok, {@ip, _}} <- :quicer.peername(conn),
         :ok <- :quicer.async_handshake(conn),
         :ok <- await_handshake(conn),
         {:ok, ^conn} <- :quicer.async_accept_stream(conn, %{active: false}),
         {:ok, stream} <- await_stream(conn),
         {:ok, 0} <- :quicer.get_stream_id(stream) do
      {:ok, stream}
    end
  end

  defp serve(conn, handler), do: run_connection(conn, fn -> open_server_stream(conn) end, handler)

  defp run_connection(conn, prepare, fun) do
    case prepare.() do
      {:ok, stream} ->
        try do
          fun.(stream)
        after
          :quicer.close_stream(stream, @close_timeout)
          close_connection(conn)
          flush_events(stream)
        end

      error ->
        close_connection(conn)
        normalize_error(error)
    end
  end

  defp await_certificate(conn, anchors, deadline) do
    receive do
      {:quic, :peer_cert_received, ^conn, {cert, [root | _] = chain}} ->
        # MsQuic can add system roots alongside cacertfile. Quicer exposes the
        # OpenSSL-verified chain in root-to-leaf order; require our own anchor.
        with true <- root in anchors and List.last(chain) == cert,
             :ok <- verify_ip_san(cert) do
          :quicer.complete_cert_validation(conn, true, 0)
        else
          false -> reject_certificate(conn, 48, :ca_not_explicit)
          {:error, reason} -> reject_certificate(conn, 42, reason)
        end

      {:quic, :peer_cert_received, ^conn, _} ->
        reject_certificate(conn, 42, :missing_certificate_chain)

      {:quic, :connected, ^conn, _} ->
        {:error, :missing_certificate_validation}

      {:quic, :transport_shutdown, ^conn, reason} ->
        {:error, {:transport_down, reason}}

      {:quic, :closed, ^conn, _} ->
        {:error, :closed}
    after
      remaining(deadline) -> {:error, :timeout}
    end
  end

  defp reject_certificate(conn, alert, reason) do
    :quicer.complete_cert_validation(conn, false, alert)
    {:error, reason}
  end

  defp await_handshake(conn, deadline \\ deadline()) do
    receive do
      {:quic, :connected, ^conn, %{is_resumed: false, alpns: @alpn}} ->
        :ok

      {:quic, :connected, ^conn, _} ->
        {:error, :unexpected_handshake}

      {:quic, :transport_shutdown, ^conn, reason} ->
        {:error, {:transport_down, reason}}

      {:quic, :closed, ^conn, _} ->
        {:error, :closed}
    after
      remaining(deadline) -> {:error, :timeout}
    end
  end

  # The client can inspect the negotiated version. MsQuic's server only allows
  # TLS 1.3 and can discard its TLS handshake state before this query is made.
  defp verify_tls_version(conn) do
    case :quicer.getopt(conn, :handshake_info, :quic_tls) do
      {:ok, %{tls_protocol_version: :tlsv1_3}} -> :ok
      other -> {:error, {:tls_handshake_info, other}}
    end
  end

  defp verify_ip_san(cert) do
    if :public_key.pkix_verify_hostname(cert, [{:ip, @ip}]),
      do: :ok,
      else: {:error, :loopback_ip_san_required}
  rescue
    _ -> {:error, :invalid_peer_certificate}
  end

  defp await_stream(conn) do
    receive do
      {:quic, :new_stream, stream, %{flags: 0}} -> {:ok, stream}
      {:quic, :new_stream, _stream, _} -> {:error, :unexpected_stream}
      {:quic, :closed, ^conn, _} -> {:error, :closed}
    after
      @timeout -> {:error, :timeout}
    end
  end

  defp close_connection(conn) do
    :quicer.close_connection(conn, 0, 0, @close_timeout)
    flush_events(conn)
  end

  defp flush_events(handle) do
    receive do
      {:quic, _, ^handle, _} -> flush_events(handle)
    after
      0 -> :ok
    end
  end

  defp recv_exact(_stream, 0, _deadline, acc), do: {:ok, IO.iodata_to_binary(Enum.reverse(acc))}

  defp recv_exact(stream, n, deadline, acc) do
    if remaining(deadline) == 0 do
      abort_on_timeout(stream)
    else
      # quicer.recv/2 waits indefinitely after not_ready. Use the same passive
      # NIF read, but put a deadline on its continue notification.
      case :quicer_nif.recv(stream, min(n, @window)) do
        {:ok, bin} when is_binary(bin) and byte_size(bin) > 0 ->
          recv_exact(stream, n - byte_size(bin), deadline, [bin | acc])

        {:ok, :not_ready} ->
          receive do
            {:quic, :continue, ^stream, _} -> recv_exact(stream, n, deadline, acc)
            {:quic, :peer_send_shutdown, ^stream, _} -> {:error, :closed}
            {:quic, :peer_send_aborted, ^stream, _} -> {:error, :peer_send_aborted}
            {:quic, :stream_closed, ^stream, _} -> {:error, :closed}
          after
            remaining(deadline) -> abort_on_timeout(stream)
          end

        error ->
          normalize_error(error)
      end
    end
  end

  defp send_chunks(_stream, <<>>, _deadline), do: :ok

  defp send_chunks(stream, bytes, deadline) do
    size = min(byte_size(bytes), @window)
    <<chunk::binary-size(size), rest::binary>> = bytes

    if remaining(deadline) == 0 do
      abort_on_timeout(stream)
    else
      case :quicer.async_send(stream, chunk, @send_sync) do
        {:ok, ^size} ->
          receive do
            {:quic, :send_complete, ^stream, false} -> send_chunks(stream, rest, deadline)
            {:quic, :send_complete, ^stream, true} -> {:error, :cancelled}
            {:quic, :peer_receive_aborted, ^stream, _} -> {:error, :peer_receive_aborted}
            {:quic, :stream_closed, ^stream, _} -> {:error, :closed}
          after
            remaining(deadline) -> abort_on_timeout(stream)
          end

        error ->
          normalize_error(error)
      end
    end
  end

  defp abort_on_timeout(stream) do
    :quicer.async_shutdown_stream(stream, @stream_abort, 0)
    {:error, :timeout}
  end

  defp to_binary(data) do
    {:ok, IO.iodata_to_binary(data)}
  rescue
    ArgumentError -> {:error, :badarg}
  end

  defp native_path(path, kind) do
    case IO.chardata_to_string(path) do
      # Do not let quicer silently discard a CA path that exceeds PATH_MAX.
      path when byte_size(path) in 1..1023 ->
        if :binary.match(path, <<0>>) == :nomatch and File.regular?(path),
          do: {:ok, :binary.bin_to_list(path)},
          else: {:error, {:invalid_path, kind}}

      _ ->
        {:error, {:invalid_path, kind}}
    end
  rescue
    _ in [ArgumentError, FunctionClauseError, UnicodeConversionError] ->
      {:error, {:invalid_path, kind}}
  end

  defp read_anchors(path) do
    with {:ok, pem} <- File.read(:erlang.list_to_binary(path)),
         [_ | _] = certs <-
           for({:Certificate, der, :not_encrypted} <- :public_key.pem_decode(pem), do: der) do
      {:ok, certs}
    else
      _ -> {:error, :invalid_ca_file}
    end
  rescue
    _ -> {:error, :invalid_ca_file}
  end

  defp ensure_quicer do
    if System.get_env("QUICER_SKIP_NIF_LOAD") == "1" do
      {:error, {:quicer_unavailable, {:disabled, "QUICER_SKIP_NIF_LOAD=1"}}}
    else
      # An application can be started with quicer's stub module; probe an actual NIF.
      with {:module, :quicer_nif} <- Code.ensure_loaded(:quicer_nif),
           {:ok, _} <- Application.ensure_all_started(:quicer),
           {:ok, _} <- :quicer.perf_counters() do
        :ok
      else
        {:error, :nofile} -> {:error, {:quicer_unavailable, :missing_optional_dependency}}
        {:error, :on_load_failure} -> {:error, {:quicer_unavailable, :nif_load_failed}}
        {:error, reason} -> {:error, {:quicer_unavailable, reason}}
      end
    end
  catch
    :error, :nif_library_not_loaded -> {:error, {:quicer_unavailable, :nif_not_loaded}}
  end

  defp normalize_error({:error, _} = error), do: error
  defp normalize_error({:error, reason, detail}), do: {:error, {reason, detail}}
  defp normalize_error(other), do: {:error, {:unexpected_quicer_result, other}}

  defp deadline, do: System.monotonic_time(:millisecond) + @timeout
  defp remaining(deadline), do: max(0, deadline - System.monotonic_time(:millisecond))
end
