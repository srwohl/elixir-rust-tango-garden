defmodule Tango.Observe do
  @moduledoc """
  Live-topology introspection for the phase-08 runtime (B5).

  A dependency-free read model over the running instances: every `Tango.Server`
  joins the `Tango.Instances` registry at boot, and this module turns that into
  flat rows of devices and pollers across *all* instances. It is what the opt-in
  `Tango.Dashboard` renders, but it is equally usable from IEx/`:observer`.

  The metrics here are deliberately cheap and non-perturbing: device identity comes
  from the Registry value the device already published (no call into the device),
  and `mailbox` is `Process.info(:message_queue_len)` — the BEAM's free, accurate
  load signal. `dev_state` is a best-effort, time-bounded debug peek so a busy
  device can never stall the view.
  """

  @doc "The live `Tango.Server` instances (each a `%{device_registry, poll_registry, server_id, supervisor}`)."
  @spec instances() :: [map()]
  def instances do
    if Process.whereis(Tango.Instances) do
      Tango.Instances
      |> Registry.lookup(:servers)
      |> Enum.map(fn {sup, meta} -> Map.put(meta, :supervisor, sup) end)
    else
      []
    end
  end

  @doc """
  Every served object across all instances, as rows of
  `%{object_key, name, class, role, dev_state, mailbox, server_id, pid}`.
  """
  @spec devices() :: [map()]
  def devices do
    for inst <- instances(), {object_key, pid, value} <- registry_entries(inst.device_registry) do
      %{
        object_key: object_key,
        name: value[:name],
        class: value[:class],
        role: value[:role],
        dev_state: dev_state(pid),
        mailbox: mailbox(pid),
        server_id: inst.server_id,
        pid: pid
      }
    end
  end

  @doc """
  Every active poller across all instances, as its published status map enriched
  with `:server_id`, `:mailbox`, and `:pid`.
  """
  @spec pollers() :: [map()]
  def pollers do
    for inst <- instances(), {_key, pid, status} <- registry_entries(inst.poll_registry) do
      Map.merge(status, %{server_id: inst.server_id, mailbox: mailbox(pid), pid: pid})
    end
  end

  # All {key, pid, value} entries of a Registry; `[]` if it has gone away.
  defp registry_entries(registry) do
    Registry.select(registry, [{{:"$1", :"$2", :"$3"}, [], [{{:"$1", :"$2", :"$3"}}]}])
  rescue
    ArgumentError -> []
  end

  defp mailbox(pid) do
    case Process.info(pid, :message_queue_len) do
      {:message_queue_len, n} -> n
      nil -> nil
    end
  end

  # Best-effort, non-mutating read of the device's current Tango state through the
  # GenServer's state (a bounded debug peek; `:unknown` if the device is busy/gone).
  defp dev_state(pid) do
    %{obj: %{mod: mod, state: state}} = :sys.get_state(pid, 100)
    mod.dev_state(state)
  catch
    _, _ -> :unknown
  end
end
