defmodule Tango.EventBus do
  @moduledoc """
  In-VM event fan-out for the phase-08 runtime (B3) — the BEAM analogue of
  cppTango's `EventSupplier`, but *off the call path*.

  It is a thin wrapper over a duplicate-key `Registry`: a topic is the cppTango
  event-topic string (`<fqdn><device>/<attr>.<event_type>`), a subscriber is any
  process, and a publisher (a `Tango.Attr.Poller`) hands the bus a decoded event
  with no idea who consumes it. Today the only consumer is `Tango.Event.ZmqBridge`
  (which PUBs ZMQ frames); tomorrow a gRPC stream or `Phoenix.PubSub` adapter
  subscribes to the very same topics — the device emitting a change neither knows
  nor cares (the `EventChannel` port the docs call for).

  Start one per server instance: `{Registry, keys: :duplicate, name: bus}`.
  """

  @typedoc "A cppTango event-topic string, e.g. `tango://h:10000/a/b/c/attr.idl5_change`."
  @type topic :: binary()

  @typedoc "What a poller publishes: a value event or an error event for `topic`."
  @type event :: {:event, topic(), attr_value :: map()} | {:error, topic(), Tango.DevFailed.t()}

  @doc "Child spec for the instance's bus registry."
  @spec child_spec(atom()) :: Supervisor.child_spec()
  def child_spec(name) do
    Registry.child_spec(keys: :duplicate, name: name)
  end

  @doc "Subscribe the calling process to `topic`. Delivered as `{:tango_event, event}`."
  @spec subscribe(atom(), topic()) :: :ok
  def subscribe(bus, topic) do
    {:ok, _} = Registry.register(bus, topic, nil)
    :ok
  end

  @doc "Unsubscribe the calling process from `topic`."
  @spec unsubscribe(atom(), topic()) :: :ok
  def unsubscribe(bus, topic), do: Registry.unregister(bus, topic)

  @doc "Publish `event` to every subscriber of `topic`. Returns the subscriber count."
  @spec publish(atom(), topic(), event()) :: non_neg_integer()
  def publish(bus, topic, event) do
    Registry.dispatch(bus, topic, fn entries ->
      for {pid, _} <- entries, do: send(pid, {:tango_event, event})
    end)

    Registry.count_match(bus, topic, nil)
  end
end
