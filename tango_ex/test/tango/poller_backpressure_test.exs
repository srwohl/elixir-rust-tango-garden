defmodule Tango.PollerBackpressureTest do
  @moduledoc """
  B4 acceptance for the bounded read lane: a slow `read_attribute` runs off the
  poller process, at most `max_in_flight` reads overlap, and extra ticks are
  coalesced (counted as skipped polls) rather than queued. Drives a device whose
  read deliberately blocks longer than the poll period to force overlap, then
  observes the live `DevPollStatus` counters in the poll registry.
  """
  use ExUnit.Case, async: true

  alias Tango.Polling

  defmodule SlowDevice do
    @behaviour Tango.Device

    @impl true
    def init(opts),
      do: %{name: Keyword.fetch!(opts, :name), v: 1.0, delay: Keyword.get(opts, :delay, 200)}

    @impl true
    def name(s), do: s.name

    @impl true
    def dev_state(_s), do: :ON

    @impl true
    def status(_s), do: "ok"

    @impl true
    def attributes(_s),
      do: [%{name: "slow", data_type: :dev_double, data_format: :SCALAR, writable: :READ}]

    @impl true
    # A read that blocks far longer than the poll period, to force overlap.
    def read_attribute("slow", s) do
      Process.sleep(s.delay)
      {:ok, s.v}
    end
  end

  test "max_in_flight bounds overlap; the default (1) is single-flight" do
    assert peak_in_flight(2) == 2
    assert peak_in_flight(1) == 1
  end

  test "ticks that arrive with every lane busy are coalesced, not queued" do
    pcfg = instance(max_in_flight: 1)
    :ok = Polling.add_obj_polling(pcfg, "slow/dev/1", :attribute, "slow", 30)

    # period 30 ms, read blocks 200 ms: most ticks land while the lane is busy.
    Process.sleep(350)
    st = status(pcfg)

    assert st.in_flight <= st.max_in_flight
    assert st.skipped_polls >= 1
    # Coalesced, not piled up: only a handful of reads actually ran.
    assert st.polls <= 5
  end

  # Sample the live in-flight count and return the peak observed.
  defp peak_in_flight(max_in_flight) do
    pcfg = instance(max_in_flight: max_in_flight)
    :ok = Polling.add_obj_polling(pcfg, "slow/dev/1", :attribute, "slow", 30)

    Enum.reduce(1..40, 0, fn _, acc ->
      Process.sleep(15)
      st = status(pcfg)
      # The bound is never exceeded.
      assert st.in_flight <= max_in_flight
      max(acc, st.in_flight)
    end)
  end

  defp status(pcfg) do
    [{_pid, status}] = Registry.lookup(pcfg.poll_registry, {"slow/dev/1", :attribute, "slow"})
    status
  end

  defp instance(opts) do
    id = System.unique_integer([:positive])
    registry = Module.concat([__MODULE__, Registry, "I#{id}"])
    eventbus = Module.concat([__MODULE__, EventBus, "I#{id}"])
    poll_registry = Module.concat([__MODULE__, PollReg, "I#{id}"])
    poll_sup = Module.concat([__MODULE__, PollSup, "I#{id}"])

    start_supervised!(
      Supervisor.child_spec({Registry, keys: :unique, name: registry}, id: {:reg, id})
    )

    start_supervised!(
      Supervisor.child_spec({Registry, keys: :duplicate, name: eventbus}, id: {:bus, id})
    )

    start_supervised!(
      Supervisor.child_spec({Registry, keys: :unique, name: poll_registry}, id: {:preg, id})
    )

    start_supervised!(
      Supervisor.child_spec({Tango.Polling.Supervisor, name: poll_sup}, id: {:psup, id})
    )

    ctx = %{server_id: "S/1", host: "127.0.0.1", server_version: 5, doc_url: ""}

    start_supervised!(
      Supervisor.child_spec(
        Tango.Device.Server.child_spec(
          registry: registry,
          ctx: ctx,
          device: SlowDevice,
          device_args: [name: "slow/dev/1", delay: 200],
          object_key: "slow/dev",
          type_id: "IDL:Tango/Device_5:1.0",
          dev_class: "SlowDevice"
        ),
        id: {:dev, id}
      )
    )

    %{
      registry: registry,
      eventbus: eventbus,
      poll_registry: poll_registry,
      poll_sup: poll_sup,
      fqdn_prefix: "tango://test/",
      default_period_ms: 30,
      read_timeout_ms: 5_000,
      max_in_flight: Keyword.fetch!(opts, :max_in_flight)
    }
  end
end
