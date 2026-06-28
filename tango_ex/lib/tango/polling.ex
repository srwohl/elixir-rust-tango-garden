defmodule Tango.Polling do
  @moduledoc """
  The polling facade (phase 08, B3): start/stop/update `Tango.Attr.Poller`
  processes and answer `DevPollStatus`, the way cppTango's `DServer` polling
  commands do (see `docs/09-findings-polling.md`). The admin device calls these;
  boot configuration flows through `configure/2` from a `Tango.Polling.Source`.

  Every function takes a `pcfg` map — the instance's polling handles:

      %{poll_sup:, poll_registry:, registry:, eventbus:, fqdn_prefix:,
        default_period_ms:, read_timeout_ms:, max_in_flight:}

  Device *names* (what `AddObjPolling` addresses) are resolved to `object_key`s
  through the live device Registry, so the caller speaks Tango names throughout.
  """

  alias Tango.Attr.Poller
  alias Tango.Event.Topic

  @min_period_ms 10

  @doc "Start a poller per object from a source's `polled_objects/1` result (boot)."
  @spec configure(map(), [Tango.Polling.Source.polled_object()]) :: :ok
  def configure(pcfg, polled_objects) do
    Enum.each(polled_objects, fn obj ->
      device = device_for_key(pcfg.registry, obj.object_key)

      if device do
        start_poller(pcfg, %{
          device: device,
          object_key: obj.object_key,
          type: obj.type,
          name: obj.name,
          period_ms: obj.period_ms,
          abs_change: obj.abs_change,
          rel_change: obj.rel_change
        })
      end
    end)
  end

  @doc """
  Ensure an attribute is polled for change events (a subscription auto-starts
  polling at `default_period_ms` if not already polled). Returns `:ok` or a
  `Tango.DevFailed` when the device/attribute can't be resolved.
  """
  @spec ensure_attr_poller(map(), binary(), binary()) :: :ok | {:error, Tango.DevFailed.t()}
  def ensure_attr_poller(pcfg, device, attr) do
    # `add_obj_polling` already resolves the device and reports not-found, so the
    # only thing to short-circuit here is an attribute that is already polled.
    if polling?(pcfg, device, :attribute, attr) do
      :ok
    else
      add_obj_polling(pcfg, device, :attribute, attr, pcfg.default_period_ms)
    end
  end

  @doc "cppTango `AddObjPolling`: start polling `device`/`type`/`name` at `period_ms`."
  @spec add_obj_polling(map(), binary(), :attribute | :command, binary(), pos_integer()) ::
          :ok | {:error, Tango.DevFailed.t()}
  def add_obj_polling(_pcfg, _device, _type, _name, period_ms) when period_ms < @min_period_ms do
    {:error, not_found("Polling period must be >= #{@min_period_ms} ms")}
  end

  def add_obj_polling(pcfg, device, type, name, period_ms) do
    case object_key_for(pcfg.registry, device) do
      nil ->
        {:error, not_found("Device #{device} not found")}

      object_key ->
        start_poller(pcfg, %{
          device: device,
          object_key: object_key,
          type: type,
          name: name,
          period_ms: period_ms,
          abs_change: nil,
          rel_change: nil
        })
    end
  end

  @doc "cppTango `RemObjPolling`: stop polling and fire an error event to subscribers."
  @spec rem_obj_polling(map(), binary(), :attribute | :command, binary()) ::
          :ok | {:error, Tango.DevFailed.t()}
  def rem_obj_polling(pcfg, device, type, name) do
    case lookup(pcfg.poll_registry, {device, type, name}) do
      nil ->
        {:error, poll_obj_not_found(name)}

      pid ->
        # cppTango fires an error event so subscribers relying on polling learn it
        # stopped, then tears the poller down.
        topic = Topic.event(pcfg.fqdn_prefix, device, name, "idl5_change")
        Tango.EventBus.publish(pcfg.eventbus, topic, {:error, topic, polling_stopped(name)})
        DynamicSupervisor.terminate_child(pcfg.poll_sup, pid)
        :ok
    end
  end

  @doc "cppTango `UpdObjPollingPeriod`: change an existing object's period."
  @spec upd_period(map(), binary(), :attribute | :command, binary(), pos_integer()) ::
          :ok | {:error, Tango.DevFailed.t()}
  def upd_period(pcfg, device, type, name, period_ms) do
    case lookup(pcfg.poll_registry, {device, type, name}) do
      nil -> {:error, poll_obj_not_found(name)}
      pid -> GenServer.cast(pid, {:set_period, period_ms})
    end
  end

  @doc "cppTango `StartPolling` / `StopPolling`: resume / pause every poller."
  @spec start_polling(map()) :: :ok
  def start_polling(pcfg), do: each_poller(pcfg, &GenServer.cast(&1, :resume))

  @spec stop_polling(map()) :: :ok
  def stop_polling(pcfg), do: each_poller(pcfg, &GenServer.cast(&1, :pause))

  @doc "cppTango `DevPollStatus`: one multiline status string per polled object of `device`."
  @spec poll_status(map(), binary()) :: [binary()]
  def poll_status(pcfg, device) do
    pcfg.poll_registry
    |> statuses()
    |> Enum.filter(&(&1.device == device))
    |> Enum.map(&format_status/1)
  end

  # ---- internals ---------------------------------------------------------

  # Optional poller knobs forwarded only when the instance configured them; when
  # absent (e.g. a hand-built pcfg) the poller's own init defaults apply, so the
  # default lives in exactly one place per knob (server.ex edge + poller floor).
  @passthrough_keys [:read_timeout_ms, :max_in_flight]

  defp start_poller(pcfg, obj) do
    passthrough = for k <- @passthrough_keys, Map.has_key?(pcfg, k), do: {k, Map.fetch!(pcfg, k)}

    opts =
      Map.to_list(obj) ++
        [
          registry: pcfg.registry,
          eventbus: pcfg.eventbus,
          poll_registry: pcfg.poll_registry,
          fqdn_prefix: pcfg.fqdn_prefix
        ] ++ passthrough

    case DynamicSupervisor.start_child(pcfg.poll_sup, Poller.child_spec(opts)) do
      {:ok, _pid} -> :ok
      {:error, {:already_started, _pid}} -> :ok
      {:error, reason} -> {:error, not_found("Could not start poller: #{inspect(reason)}")}
    end
  end

  defp polling?(pcfg, device, type, name),
    do: lookup(pcfg.poll_registry, {device, type, name}) != nil

  defp lookup(poll_registry, key) do
    case Registry.lookup(poll_registry, key) do
      [{pid, _}] -> pid
      [] -> nil
    end
  end

  defp each_poller(pcfg, fun) do
    for {_key, pid, _status} <- entries(pcfg.poll_registry), do: fun.(pid)
    :ok
  end

  defp statuses(poll_registry) do
    for {_key, _pid, status} <- entries(poll_registry), is_map(status), do: status
  end

  defp entries(poll_registry) do
    Registry.select(poll_registry, [{{:"$1", :"$2", :"$3"}, [], [{{:"$1", :"$2", :"$3"}}]}])
  end

  # Resolve a Tango device name -> its object_key via the device Registry value.
  defp object_key_for(registry, device) do
    registry
    |> device_entries()
    |> Enum.find_value(fn {key, val} -> if val[:name] == device, do: key end)
  end

  defp device_for_key(registry, object_key) do
    case Registry.lookup(registry, object_key) do
      [{_pid, %{name: name}}] -> name
      _ -> nil
    end
  end

  defp device_entries(registry) do
    registry
    |> Registry.select([{{:"$1", :_, :"$2"}, [], [{{:"$1", :"$2"}}]}])
    |> Enum.filter(fn {_key, val} -> is_map(val) end)
  end

  defp format_status(s) do
    Enum.join(
      [
        "Polled #{s.type} name = #{s.name}",
        "Polling period (mS) = #{s.period_ms}",
        "Polling ring buffer depth = #{s.depth}",
        "Time needed for the last reading (mS) = #{ms(s.last_exec_us)}",
        "Read timeout (mS) = #{s.read_timeout_ms}",
        "Reads in flight = #{s.in_flight}/#{s.max_in_flight}",
        "Skipped polls = #{s.skipped_polls}",
        "Timeout count = #{s.timeout_count}",
        "Late reply count = #{s.late_reply_count}",
        "Last timeout at = #{at(s.last_timeout_at)}",
        "Polling status = #{if s.running, do: "ON", else: "STOPPED"}",
        "Last error = #{format_error(s.last_error)}"
      ],
      "\n"
    )
  end

  defp ms(nil), do: "n/a"
  defp ms(us), do: :erlang.float_to_binary(us / 1000, decimals: 3)

  defp at(nil), do: "never"
  defp at(epoch_ms), do: to_string(epoch_ms)

  defp format_error(nil), do: "none"
  defp format_error(%Tango.DevFailed{errors: [%{desc: desc} | _]}), do: desc
  defp format_error(_), do: "unknown"

  defp not_found(desc) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_DeviceNotFound",
        severity: :ERR,
        desc: desc,
        origin: "Tango.Polling"
      }
    ])
  end

  defp poll_obj_not_found(name) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_PollObjNotFound",
        severity: :ERR,
        desc: "Object #{name} not polled",
        origin: "Tango.Polling"
      }
    ])
  end

  defp polling_stopped(name) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_PollObjNotFound",
        severity: :ERR,
        desc: "No event possible on attribute #{name}. Polling has just being stopped!",
        origin: "Tango.Polling"
      }
    ])
  end
end
