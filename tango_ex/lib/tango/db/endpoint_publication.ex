defmodule Tango.Db.EndpointPublication do
  @moduledoc """
  Opt-in publication of a running `Tango.Server`'s dual-stack offers.

  Define the devices in the Database before starting this process. It snapshots
  real listeners after startup; it does not define devices, accept connections,
  or choose a route for clients. The caller must own these device exports.

  Offers are withdrawn on stop, owner exit, or loss of the snapshotted IIOP
  listener. Losing QUIC alone intentionally leaves the working IOR available.
  There is no automatic republishing on restart. A VM killed without cleanup
  can leave stale exports, as with legacy Tango.
  """

  use GenServer
  require Logger

  alias Tango.{Db, Server}

  @doc "Publish the instance's offers using explicit `:host` and `:version` metadata."
  def start(server, db, opts) do
    if Enum.all?(
         [opts[:host], opts[:version]],
         &(is_binary(&1) and &1 != "" and String.valid?(&1))
       ) do
      GenServer.start(__MODULE__, {self(), server, db, opts}, timeout: :infinity)
    else
      {:error, :invalid_endpoint_metadata}
    end
  end

  @doc "Withdraw this publication; returns any names the Database failed to unexport."
  def stop(publication) do
    GenServer.call(publication, :stop, :infinity)
  catch
    :exit, {:noproc, _} -> :ok
  end

  @impl true
  def init({owner, server, db, opts}) do
    meta = %{host: opts[:host], version: opts[:version], pid: System.pid()}
    rpc = Keyword.take(opts, [:timeout])

    with {:ok, %{offers: [_ | _] = offers, iiop_listener: listener}} <-
           Server.endpoint_snapshot(server) do
      refs = Enum.map([owner, listener], &Process.monitor/1)

      case publish(db, offers, meta, rpc, []) do
        {:ok, names} ->
          {:ok, %{db: db, names: names, refs: refs, rpc: rpc}}

        {:error, {reason, names}} ->
          case withdraw(db, names, rpc) do
            :ok -> {:stop, reason}
            {:error, failures} -> {:stop, {reason, {:rollback, failures}}}
          end
      end
    else
      {:ok, %{offers: []}} -> {:stop, :no_endpoint_offers}
      {:error, reason} -> {:stop, reason}
    end
  end

  @impl true
  def handle_call(:stop, _from, state) do
    {:stop, :normal, withdraw(state.db, state.names, state.rpc), %{state | names: []}}
  end

  @impl true
  def handle_info({:DOWN, ref, :process, _, _}, state) do
    if ref in state.refs, do: {:stop, :normal, state}, else: {:noreply, state}
  end

  @impl true
  def terminate(_reason, state) do
    case withdraw(state.db, state.names, state.rpc) do
      :ok -> :ok
      {:error, failures} -> Logger.warning("endpoint withdrawal failed: #{inspect(failures)}")
    end
  end

  defp publish(_db, [], _meta, _rpc, names), do: {:ok, names}

  defp publish(db, [offer | rest], meta, rpc, names) do
    # Even a timed-out Database reply may have committed the export.
    attempted = [offer.device | names]

    case attempt(fn -> Db.export_device_endpoints(db, Map.merge(offer, meta), rpc) end) do
      :ok -> publish(db, rest, meta, rpc, attempted)
      {:error, reason} -> {:error, {{:export, offer.device, reason}, attempted}}
    end
  end

  defp withdraw(db, names, rpc) do
    failures =
      for name <- names,
          {:error, reason} <- [attempt(fn -> Db.unexport_device(db, name, rpc) end)],
          do: {name, reason}

    if failures == [], do: :ok, else: {:error, failures}
  end

  defp attempt(fun) do
    fun.()
  rescue
    error -> {:error, error}
  catch
    :exit, reason -> {:error, reason}
  end
end
