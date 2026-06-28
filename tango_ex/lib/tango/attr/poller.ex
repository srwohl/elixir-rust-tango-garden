defmodule Tango.Attr.Poller do
  @moduledoc """
  One polled attribute as its own process (phase 08, B3) — the BEAM realization of
  a cppTango `PollObj` + its slice of the `PollThread` loop (see
  `docs/09-findings-polling.md`).

  On a `period_ms` timer it reads the attribute by dispatching a
  `%Tango.Op.ReadAttributes{}` at the owning device process (reusing the validated
  read path — the poller never touches CDR), keeps a small ring for `DevPollStatus`,
  runs cppTango's change criteria, and publishes a change event to `Tango.EventBus`
  *off the call path*. Like cppTango's `detect_change`, the **first read after start
  always fires** (the baseline event a fresh subscriber expects).

  It registers itself in the instance poll-registry under `{device, type, name}`
  with its live status as the Registry value, so the admin device answers
  `DevPollStatus` / `AddObjPolling` introspection straight from the registry.

  Change criteria (symmetric bands; cppTango stores `[neg, pos]` — we take the
  magnitude): fire when `abs_change` or `rel_change` (%) is exceeded by any element;
  with neither configured, fire on any inequality. Non-numeric values compare by
  equality.

  B4 backpressure: the read runs in a spawned, monitored worker under a timeout,
  off the poller process, so a slow `read_attribute` can never block status,
  change detection, or the timer. At most `max_in_flight` reads may overlap (a
  ref-keyed in-flight set); a tick that arrives with every lane busy is *coalesced*
  (counted as a skipped poll), never queued — slow hardware cannot build an
  unbounded backlog. A read that exceeds `read_timeout_ms` becomes a Tango poll
  error and frees its lane immediately (the worker is abandoned; its eventual reply
  is counted as a late reply, never published as a stale change). With concurrent
  lanes (`max_in_flight > 1`) an older-started read that finishes after a newer one
  is counted for status but never drives change detection backward.

  `max_in_flight` defaults to 1 (single-flight, the cppTango-like coalescing poll);
  raise it only for hardware that benefits from overlapping reads.
  """
  use GenServer

  alias Tango.{Dispatch, EventBus, Op}
  alias Tango.Event.Topic

  @spec start_link(keyword()) :: GenServer.on_start()
  def start_link(opts) do
    key =
      {Keyword.fetch!(opts, :device), Keyword.fetch!(opts, :type), Keyword.fetch!(opts, :name)}

    poll_registry = Keyword.fetch!(opts, :poll_registry)
    GenServer.start_link(__MODULE__, opts, name: {:via, Registry, {poll_registry, key}})
  end

  def child_spec(opts) do
    %{
      id: {__MODULE__, Keyword.fetch!(opts, :device), Keyword.fetch!(opts, :name)},
      start: {__MODULE__, :start_link, [opts]},
      restart: :transient,
      type: :worker
    }
  end

  @impl true
  def init(opts) do
    event_type = Keyword.get(opts, :event_type, "idl5_change")
    fqdn = Keyword.fetch!(opts, :fqdn_prefix)
    device = Keyword.fetch!(opts, :device)

    st = %{
      registry: Keyword.fetch!(opts, :registry),
      eventbus: Keyword.fetch!(opts, :eventbus),
      poll_registry: Keyword.fetch!(opts, :poll_registry),
      object_key: Keyword.fetch!(opts, :object_key),
      device: device,
      type: Keyword.fetch!(opts, :type),
      attr: Keyword.fetch!(opts, :name),
      period_ms: Keyword.fetch!(opts, :period_ms),
      abs_change: Keyword.get(opts, :abs_change),
      rel_change: Keyword.get(opts, :rel_change),
      event_type: event_type,
      topic: Topic.event(fqdn, device, Keyword.fetch!(opts, :name), event_type),
      ring_depth: Keyword.get(opts, :ring_depth, 10),
      # change-detect + status state
      last: nil,
      ring: [],
      polls: 0,
      last_exec_us: nil,
      last_poll_at: nil,
      read_timeout_ms: Keyword.get(opts, :read_timeout_ms, 5_000),
      max_in_flight: max(Keyword.get(opts, :max_in_flight, 1), 1),
      # ref => %{pid, mon, timer, started_us}; size is the live concurrency.
      in_flight: %{},
      # monotonic start of the newest read whose result was applied, so a stale
      # (older-started) concurrent result never drives change detection backward.
      applied_started_us: nil,
      skipped_polls: 0,
      timeout_count: 0,
      late_reply_count: 0,
      last_timeout_at: nil,
      running: true
    }

    publish_status(st)
    # Poll immediately so a fresh subscriber gets the baseline event at once.
    send(self(), :poll)
    {:ok, st}
  end

  @impl true
  def handle_info(:poll, %{running: false} = st) do
    schedule(st)
    {:noreply, st}
  end

  # Every lane busy: coalesce this tick (count it, don't queue it).
  def handle_info(:poll, %{in_flight: in_flight, max_in_flight: max} = st)
      when map_size(in_flight) >= max do
    st = %{st | skipped_polls: st.skipped_polls + 1, last_poll_at: System.os_time(:millisecond)}
    publish_status(st)
    schedule(st)
    {:noreply, st}
  end

  def handle_info(:poll, st) do
    st = start_read(st)
    publish_status(st)
    schedule(st)
    {:noreply, st}
  end

  def handle_info({:poll_read_result, ref, result}, st) do
    case pop_flight(st, ref) do
      {nil, st} ->
        # A reply from an abandoned (timed-out) read: count it, never re-finish.
        st = %{st | late_reply_count: st.late_reply_count + 1}
        publish_status(st)
        {:noreply, st}

      {flight, st} ->
        cancel_timer(flight.timer)
        Process.demonitor(flight.mon, [:flush])
        exec_us = System.monotonic_time(:microsecond) - flight.started_us
        {:noreply, finish_read(st, result, flight.started_us, exec_us)}
    end
  end

  def handle_info({:poll_timeout, ref}, st) do
    case pop_flight(st, ref) do
      {nil, st} ->
        {:noreply, st}

      {flight, st} ->
        # Abandon the worker so the timeout frees its lane at once; its eventual
        # reply will arrive with an unknown ref and be counted as a late reply.
        Process.demonitor(flight.mon, [:flush])

        st = %{
          st
          | timeout_count: st.timeout_count + 1,
            last_timeout_at: System.os_time(:millisecond)
        }

        result = {{:err, poll_failed("poll read timed out after #{st.read_timeout_ms} ms")}, nil}
        {:noreply, finish_read(st, result, flight.started_us, st.read_timeout_ms * 1000)}
    end
  end

  def handle_info({:DOWN, mon, :process, _pid, reason}, st) do
    case pop_flight_by_mon(st, mon) do
      {nil, st} ->
        {:noreply, st}

      {flight, st} ->
        cancel_timer(flight.timer)
        exec_us = System.monotonic_time(:microsecond) - flight.started_us
        result = {{:err, poll_failed("poll read worker exited: #{inspect(reason)}")}, nil}
        {:noreply, finish_read(st, result, flight.started_us, exec_us)}
    end
  end

  def handle_info(_msg, st), do: {:noreply, st}

  @impl true
  def handle_cast({:set_period, ms}, st) do
    st = %{st | period_ms: ms}
    publish_status(st)
    {:noreply, st}
  end

  def handle_cast(:pause, st), do: {:noreply, %{st | running: false}}

  def handle_cast(:resume, %{running: false} = st) do
    send(self(), :poll)
    {:noreply, %{st | running: true}}
  end

  def handle_cast(:resume, st), do: {:noreply, st}

  # ---- read + publish ----------------------------------------------------

  defp start_read(st) do
    parent = self()
    ref = make_ref()
    registry = st.registry
    object_key = st.object_key
    attr = st.attr

    {pid, mon} =
      spawn_monitor(fn ->
        send(parent, {:poll_read_result, ref, read_once(registry, object_key, attr)})
      end)

    timer = Process.send_after(self(), {:poll_timeout, ref}, st.read_timeout_ms)

    flight = %{
      pid: pid,
      mon: mon,
      timer: timer,
      started_us: System.monotonic_time(:microsecond)
    }

    %{st | in_flight: Map.put(st.in_flight, ref, flight)}
  end

  # Take a flight out of the in-flight set by its ref (or by the monitor that
  # fired). `{nil, st}` means it was already removed (an abandoned/duplicate event).
  defp pop_flight(st, ref) do
    case Map.pop(st.in_flight, ref) do
      {nil, _} -> {nil, st}
      {flight, rest} -> {flight, %{st | in_flight: rest}}
    end
  end

  defp pop_flight_by_mon(st, mon) do
    case Enum.find(st.in_flight, fn {_ref, f} -> f.mon == mon end) do
      nil -> {nil, st}
      {ref, flight} -> {flight, %{st | in_flight: Map.delete(st.in_flight, ref)}}
    end
  end

  defp read_once(registry, object_key, attr) do
    op = %Op.ReadAttributes{target: object_key, names: [attr]}

    registry
    |> Dispatch.dispatch(op)
    |> read_result()
  end

  defp read_result(result) do
    case result do
      %Tango.Reply{payload: [av5 | _]} ->
        case Map.get(av5, :quality) do
          :ATTR_INVALID -> {{:err, devfailed(av5)}, av5}
          _ -> {{:ok, value_list(av5)}, av5}
        end

      other ->
        {{:err, fault_devfailed(other)}, nil}
    end
  end

  defp finish_read(st, {cur, av5}, started_us, exec_us) do
    st = %{
      st
      | polls: st.polls + 1,
        last_exec_us: exec_us,
        last_poll_at: System.os_time(:millisecond)
    }

    st = record(st, cur)

    st =
      if newest?(st, started_us) do
        st = %{st | applied_started_us: started_us}

        if changed?(st.last, cur, st.abs_change, st.rel_change) do
          publish(st, cur, av5)
          %{st | last: cur}
        else
          st
        end
      else
        # A stale result (an older-started concurrent read that landed after a
        # newer one): counted above for status, but it must not move `last` back.
        st
      end

    publish_status(st)
    st
  end

  # With a single lane (default) every result is the newest; the guard only bites
  # when `max_in_flight > 1` lets reads finish out of start order.
  defp newest?(%{applied_started_us: nil}, _started_us), do: true
  defp newest?(%{applied_started_us: applied}, started_us), do: started_us >= applied

  defp cancel_timer(nil), do: :ok

  defp cancel_timer(timer) do
    Process.cancel_timer(timer)
    :ok
  end

  defp publish(st, {:ok, _}, av5),
    do: EventBus.publish(st.eventbus, st.topic, {:event, st.topic, av5})

  defp publish(st, {:err, df}, _av5),
    do: EventBus.publish(st.eventbus, st.topic, {:error, st.topic, df})

  # ---- change detection (cppTango EventSupplier::detect_change) -----------

  # First read after start always fires (no previous value).
  defp changed?(nil, _cur, _abs, _rel), do: true
  defp changed?({:ok, o}, {:ok, n}, abs, rel), do: numeric_change?(o, n, abs, rel)
  # Steady error: don't re-fire; any kind transition (value<->error) fires.
  defp changed?({:err, _}, {:err, _}, _abs, _rel), do: false
  defp changed?(_old, _new, _abs, _rel), do: true

  defp numeric_change?(o, n, _abs, _rel) when length(o) != length(n), do: true
  defp numeric_change?(o, n, nil, nil), do: o != n

  defp numeric_change?(o, n, abs, rel) do
    o |> Enum.zip(n) |> Enum.any?(fn {a, b} -> abs_hit?(a, b, abs) or rel_hit?(a, b, rel) end)
  end

  defp abs_hit?(a, b, abs) when is_number(a) and is_number(b) and is_number(abs),
    do: Kernel.abs(b - a) >= abs

  defp abs_hit?(_a, _b, _abs), do: false

  defp rel_hit?(a, b, rel) when is_number(a) and is_number(b) and is_number(rel) and a != 0,
    do: Kernel.abs((b - a) * 100 / a) >= rel

  defp rel_hit?(_a, _b, _rel), do: false

  # ---- status (DevPollStatus) --------------------------------------------

  defp record(st, cur) do
    entry = %{at: st.last_poll_at, exec_us: st.last_exec_us, value: cur}
    %{st | ring: Enum.take([entry | st.ring], st.ring_depth)}
  end

  defp publish_status(st) do
    status = %{
      device: st.device,
      type: st.type,
      name: st.attr,
      period_ms: st.period_ms,
      depth: length(st.ring),
      polls: st.polls,
      last_exec_us: st.last_exec_us,
      last_poll_at: st.last_poll_at,
      # last_error is fully derived from the last recorded value (no separate state).
      last_error: error_of(st.last),
      read_timeout_ms: st.read_timeout_ms,
      max_in_flight: st.max_in_flight,
      in_flight: map_size(st.in_flight),
      skipped_polls: st.skipped_polls,
      timeout_count: st.timeout_count,
      late_reply_count: st.late_reply_count,
      last_timeout_at: st.last_timeout_at,
      running: st.running
    }

    Registry.update_value(st.poll_registry, {st.device, st.type, st.attr}, fn _ -> status end)
  end

  defp error_of({:err, df}), do: df
  defp error_of(_), do: nil

  defp value_list(%{value: {_disc, v}}) when is_list(v), do: v
  defp value_list(%{value: {_disc, v}}), do: [v]
  defp value_list(_), do: []

  defp devfailed(%{err_list: errs}) when is_list(errs) and errs != [],
    do: Tango.DevFailed.new(errs)

  defp devfailed(_), do: Tango.DevFailed.new([poll_error("attribute read invalid")])

  defp fault_devfailed(%Tango.Fault{kind: :user, exception: e}), do: e
  defp fault_devfailed(%Tango.Fault{kind: :system, id: id}), do: poll_failed(id)
  defp fault_devfailed(_), do: poll_failed("poll failed")

  # One poll-failure DevFailed builder; callers supply the description.
  defp poll_failed(desc), do: Tango.DevFailed.new([poll_error(desc)])

  defp poll_error(desc) do
    %Tango.DevError{
      reason: "API_PollThreadError",
      severity: :ERR,
      desc: desc,
      origin: "Tango.Attr.Poller"
    }
  end

  defp schedule(st), do: Process.send_after(self(), :poll, st.period_ms)
end
