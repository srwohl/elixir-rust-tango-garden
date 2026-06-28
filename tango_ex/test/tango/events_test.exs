defmodule Tango.EventsTest do
  @moduledoc """
  B3 acceptance: change events flow *off the call path* — a `Tango.Attr.Poller`
  reads an attribute on its own timer, detects a change (cppTango's criteria), and
  publishes to `Tango.EventBus`; the `Tango.Event.ZmqBridge` PUBs the validated ZMQ
  frames. Re-runs the phase-07 live ZMQ round-trip against the new tree, plus a
  chumak-free poller→bus change-detect test and the polling-admin command surface
  (AddObjPolling/UpdObjPollingPeriod/RemObjPolling/DevPollStatus).
  """
  use ExUnit.Case, async: true

  alias Tango.{Dispatch, EventBus, Op, Polling}
  alias Tango.Event.Topic

  defmodule EvDevice do
    @behaviour Tango.Device

    @impl true
    def init(opts), do: %{name: Keyword.fetch!(opts, :name), state: :ON, double_scalar: 1.5}

    @impl true
    def name(s), do: s.name

    @impl true
    def dev_state(s), do: s.state

    @impl true
    def status(_s), do: "ok"

    @impl true
    def attributes(_s),
      do: [
        %{
          name: "double_scalar",
          data_type: :dev_double,
          data_format: :SCALAR,
          writable: :READ_WRITE
        }
      ]

    @impl true
    def read_attribute("double_scalar", s), do: {:ok, s.double_scalar}

    def read_attribute(name, _s),
      do: {:error, Tango.DevFailed.new([err("API_AttrNotFound", name)])}

    @impl true
    def write_attribute("double_scalar", v, s), do: {:ok, %{s | double_scalar: v}}

    def write_attribute(name, _v, s),
      do: {:error, Tango.DevFailed.new([err("API_AttrNotFound", name)]), s}

    defp err(reason, desc),
      do: %Tango.DevError{reason: reason, severity: :ERR, desc: desc, origin: "EvDevice"}
  end

  defmodule SlowDevice do
    @behaviour Tango.Device

    @impl true
    def init(opts) do
      %{
        name: Keyword.fetch!(opts, :name),
        state: :ON,
        slow_scalar: Keyword.get(opts, :slow_scalar, 7.0),
        sleep_ms: Keyword.get(opts, :sleep_ms, 200)
      }
    end

    @impl true
    def name(s), do: s.name

    @impl true
    def dev_state(s), do: s.state

    @impl true
    def status(_s), do: "slow but ok"

    @impl true
    def attributes(_s),
      do: [
        %{
          name: "slow_scalar",
          data_type: :dev_double,
          data_format: :SCALAR,
          writable: :READ
        }
      ]

    @impl true
    def read_attribute("slow_scalar", s) do
      Process.sleep(s.sleep_ms)
      {:ok, s.slow_scalar}
    end

    def read_attribute(name, _s),
      do: {:error, Tango.DevFailed.new([err("API_AttrNotFound", name)])}

    @impl true
    def write_attribute(name, _v, s),
      do: {:error, Tango.DevFailed.new([err("API_AttrNotAllowed", name)]), s}

    defp err(reason, desc),
      do: %Tango.DevError{reason: reason, severity: :ERR, desc: desc, origin: "SlowDevice"}
  end

  # ---- 1. live ZMQ round-trip (the phase-07 oracle, write-driven changes) ----

  describe "ZMQ events end-to-end" do
    setup do
      {:ok, sup} =
        Tango.Server.start_link(
          device: EvDevice,
          device_args: [name: "sys/elixir/1"],
          object_key: "elixir/dev",
          poll_period_ms: 100,
          heartbeat_ms: 200
        )

      port = Tango.Server.port(sup)
      {:ok, adm} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/dserver")

      {:ok, dev} =
        Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/elixir/dev")

      {:ok, adm: adm, dev: dev}
    end

    test "subscribe + poller change-detect: a client SUB receives our event", %{
      adm: adm,
      dev: dev
    } do
      case Code.ensure_loaded(:chumak) do
        {:module, _} ->
          argin =
            {:dev_var_string_array, ["sys/elixir/1", "double_scalar", "subscribe", "change"]}

          assert {:ok, %{type: :dev_var_long_string_array} = reply} =
                   Tango.DeviceProxy.command_inout(adm, "ZmqEventSubscriptionChange", argin)

          assert {:ok, sub} =
                   Tango.EventSubscription.from_reply(reply,
                     device: "sys/elixir/1",
                     attribute: "double_scalar"
                   )

          assert sub.event_topic =~ "double_scalar"

          task = Task.async(fn -> Tango.Event.receive_one(sub, timeout: 5_000) end)
          Process.sleep(300)

          # Drive value changes; the poller detects each and publishes off the call path.
          Enum.each(2..12, fn n ->
            Tango.DeviceProxy.write_attribute(dev, "double_scalar", {:dev_double, n * 1.0})
            Process.sleep(80)
          end)

          assert {:ok, event} = Task.await(task, 7_000)
          assert event.kind == :event
          assert is_float(event.value) and event.value >= 2.0
          assert event.attr_value.name == "double_scalar"
          assert event.attr_value.data_type == :dev_double

        _ ->
          :ok
      end
    end

    # cppTango's EventConsumer sends a single-element ["info"] probe to discover the
    # ZMQ endpoints before any subscribe (this is what Jive sends first).
    test "the ['info'] probe returns the event-system rendezvous", %{adm: adm} do
      case Code.ensure_loaded(:chumak) do
        {:module, _} ->
          assert {:ok, %{type: :dev_var_long_string_array} = reply} =
                   Tango.DeviceProxy.command_inout(
                     adm,
                     "ZmqEventSubscriptionChange",
                     {:dev_var_string_array, ["info"]}
                   )

          assert [_tango_lib_release] = reply.lvalue
          assert [heartbeat, event] = reply.svalue
          assert heartbeat =~ ~r{^Heartbeat: tcp://}
          assert event =~ ~r{^Event: tcp://}

        _ ->
          :ok
      end
    end
  end

  # ---- 2. poller -> EventBus change detection (no ZMQ) ------------------------

  test "the poller emits an initial event and one per change, off the call path" do
    pcfg = standalone_instance()
    topic = Topic.event(pcfg.fqdn_prefix, "sys/x/1", "double_scalar", "idl5_change")
    :ok = EventBus.subscribe(pcfg.eventbus, topic)

    :ok = Polling.add_obj_polling(pcfg, "sys/x/1", :attribute, "double_scalar", 50)

    # cppTango detect_change: the first read after subscribe always fires (baseline).
    assert_receive {:tango_event, {:event, ^topic, av0}}, 1_000
    assert av0.name == "double_scalar"
    assert av0.value == {:ATT_DOUBLE, [1.5]}

    # A change fires exactly one event carrying the new value.
    Dispatch.dispatch(pcfg.registry, %Op.WriteAttributes{
      target: "x/dev",
      values: [%{name: "double_scalar", value: %{value: [9.0]}}]
    })

    assert_receive {:tango_event, {:event, ^topic, av1}}, 1_000
    assert av1.value == {:ATT_DOUBLE, [9.0]}
  end

  test "the poller times out slow reads and coalesces overlapping ticks" do
    pcfg =
      standalone_instance(
        device: SlowDevice,
        device_args: [name: "sys/slow/1", sleep_ms: 200],
        object_key: "slow/dev",
        default_period_ms: 20,
        read_timeout_ms: 50
      )

    topic = Topic.event(pcfg.fqdn_prefix, "sys/slow/1", "slow_scalar", "idl5_change")
    :ok = EventBus.subscribe(pcfg.eventbus, topic)

    :ok = Polling.add_obj_polling(pcfg, "sys/slow/1", :attribute, "slow_scalar", 20)

    assert_receive {:tango_event, {:error, ^topic, %Tango.DevFailed{} = df}}, 1_000
    assert Exception.message(df) =~ "poll read timed out after 50 ms"

    status =
      wait_for_status(pcfg, "sys/slow/1", :attribute, "slow_scalar", fn status ->
        status.timeout_count >= 1 and status.skipped_polls >= 1 and status.in_flight
      end)

    assert status.timeout_count >= 1
    assert status.skipped_polls >= 1
    assert status.in_flight

    [text_status] = Polling.poll_status(pcfg, "sys/slow/1")
    assert text_status =~ "Read timeout (mS) = 50"
    assert text_status =~ "Skipped polls = "
    assert text_status =~ "Timeout count = "
  end

  # ---- 3. polling admin command surface --------------------------------------

  test "AddObjPolling / DevPollStatus / UpdObjPollingPeriod / RemObjPolling", %{} = _ctx do
    {:ok, sup} =
      Tango.Server.start_link(
        device: EvDevice,
        device_args: [name: "sys/elixir/1"],
        object_key: "elixir/dev"
      )

    port = Tango.Server.port(sup)
    {:ok, adm} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/dserver")

    # Not polled yet.
    assert {:ok, %{value: []}} =
             Tango.DeviceProxy.command_inout(adm, "DevPollStatus", "sys/elixir/1")

    add =
      {:dev_var_long_string_array,
       %{lvalue: [250], svalue: ["sys/elixir/1", "attribute", "double_scalar"]}}

    assert {:ok, _} = Tango.DeviceProxy.command_inout(adm, "AddObjPolling", add)

    assert {:ok, %{value: [status]}} =
             Tango.DeviceProxy.command_inout(adm, "DevPollStatus", "sys/elixir/1")

    assert status =~ "double_scalar"
    assert status =~ "250"

    upd =
      {:dev_var_long_string_array,
       %{lvalue: [500], svalue: ["sys/elixir/1", "attribute", "double_scalar"]}}

    assert {:ok, _} = Tango.DeviceProxy.command_inout(adm, "UpdObjPollingPeriod", upd)

    assert {:ok, %{value: [status2]}} =
             Tango.DeviceProxy.command_inout(adm, "DevPollStatus", "sys/elixir/1")

    assert status2 =~ "500"

    rem = {:dev_var_string_array, ["sys/elixir/1", "attribute", "double_scalar"]}
    assert {:ok, _} = Tango.DeviceProxy.command_inout(adm, "RemObjPolling", rem)

    assert {:ok, %{value: []}} =
             Tango.DeviceProxy.command_inout(adm, "DevPollStatus", "sys/elixir/1")
  end

  # A standalone polling/event wiring (no Tango.Server, no sockets) for the
  # off-call-path change-detect test.
  defp standalone_instance(opts \\ []) do
    id = System.unique_integer([:positive])
    registry = Module.concat([__MODULE__, Registry, "I#{id}"])
    eventbus = Module.concat([__MODULE__, EventBus, "I#{id}"])
    poll_registry = Module.concat([__MODULE__, PollReg, "I#{id}"])
    poll_sup = Module.concat([__MODULE__, PollSup, "I#{id}"])

    start_supervised!(Supervisor.child_spec({Registry, keys: :unique, name: registry}, id: :reg))

    start_supervised!(
      Supervisor.child_spec({Registry, keys: :duplicate, name: eventbus}, id: :bus)
    )

    start_supervised!(
      Supervisor.child_spec({Registry, keys: :unique, name: poll_registry}, id: :preg)
    )

    start_supervised!({Tango.Polling.Supervisor, name: poll_sup})

    ctx = %{server_id: "S/1", host: "127.0.0.1", server_version: 5, doc_url: ""}

    start_supervised!(
      Tango.Device.Server.child_spec(
        registry: registry,
        ctx: ctx,
        device: Keyword.get(opts, :device, EvDevice),
        device_args: Keyword.get(opts, :device_args, name: "sys/x/1"),
        object_key: Keyword.get(opts, :object_key, "x/dev"),
        type_id: "IDL:Tango/Device_5:1.0",
        dev_class: Keyword.get(opts, :dev_class, "EvDevice")
      )
    )

    %{
      registry: registry,
      eventbus: eventbus,
      poll_registry: poll_registry,
      poll_sup: poll_sup,
      fqdn_prefix: "tango://test/",
      default_period_ms: Keyword.get(opts, :default_period_ms, 50),
      read_timeout_ms: Keyword.get(opts, :read_timeout_ms, 5_000),
      max_in_flight: Keyword.get(opts, :max_in_flight, 1)
    }
  end

  defp poller_status(pcfg, device, type, name) do
    [{_pid, status}] = Registry.lookup(pcfg.poll_registry, {device, type, name})
    status
  end

  defp wait_for_status(pcfg, device, type, name, pred, deadline_ms \\ 1_000) do
    deadline = System.monotonic_time(:millisecond) + deadline_ms
    do_wait_for_status(pcfg, device, type, name, pred, deadline)
  end

  defp do_wait_for_status(pcfg, device, type, name, pred, deadline) do
    status = poller_status(pcfg, device, type, name)

    cond do
      pred.(status) ->
        status

      System.monotonic_time(:millisecond) >= deadline ->
        flunk("poller status did not match before timeout: #{inspect(status)}")

      true ->
        Process.sleep(10)
        do_wait_for_status(pcfg, device, type, name, pred, deadline)
    end
  end
end
