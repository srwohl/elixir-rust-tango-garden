defmodule Tango.Device.Server do
  @moduledoc """
  A single Tango object as its own process (phase 08, the `BY_DEVICE` topology).

  Each served object — the application device, the `dserver` admin device, … —
  runs as one of these GenServers. The process *is* the serialization domain for
  its object (cppTango's per-device `TangoMonitor` becomes the mailbox), so a slow
  callback on one device no longer blocks the others and a crash is isolated to
  one object.

  It registers itself in the instance's `Registry` under its `object_key` (via a
  `{:via, Registry, …}` name) so `Tango.Dispatch` can route a decoded request to
  it. Operation handling is delegated to `Tango.Device.Ops`; this module only
  owns the object's mutable state and the GenServer plumbing.
  """
  use GenServer

  alias Tango.Device.Ops
  alias Tango.Op

  @spec start_link(keyword()) :: GenServer.on_start()
  def start_link(opts) do
    registry = Keyword.fetch!(opts, :registry)
    object_key = Keyword.fetch!(opts, :object_key)
    GenServer.start_link(__MODULE__, opts, name: {:via, Registry, {registry, object_key}})
  end

  def child_spec(opts) do
    %{
      id: {__MODULE__, Keyword.fetch!(opts, :object_key)},
      start: {__MODULE__, :start_link, [opts]},
      restart: :permanent,
      type: :worker
    }
  end

  @doc false
  def registered_objects(registry) do
    entries = Registry.select(registry, [{{:"$1", :"$2", :"$3"}, [], [{{:"$1", :"$2", :"$3"}}]}])

    objects =
      for {key, pid, %{name: name, class: _, role: _, type_id: _} = meta} <- entries,
          is_binary(name) and Process.alive?(pid),
          do: {key, meta}

    {:ok, objects}
  rescue
    ArgumentError -> {:error, :device_registry_unavailable}
  end

  @impl true
  def init(opts) do
    {:ok, %{obj: build_obj(opts), ctx: Keyword.fetch!(opts, :ctx), opts: opts}}
  end

  # Explicit `Init` (B5) is a *lifecycle* op, not a pure read: re-run the device's
  # `init/1` to a clean state in place, keeping this pid, its Registry entry, and
  # any event subscriptions — cppTango's `Init` re-creates the device without
  # dropping the client connection. (The crash path — a supervised restart — gives
  # the same fresh `init/1` for failures.) Everything else is a pure `Ops` op.
  @impl true
  def handle_call({:dispatch, %Op.CommandInout{command: cmd} = op}, _from, st)
      when is_binary(cmd) do
    if String.downcase(cmd) == "init", do: reinit(st), else: dispatch_op(op, st)
  end

  def handle_call({:dispatch, op}, _from, st), do: dispatch_op(op, st)

  defp dispatch_op(op, st) do
    {result, obj} = Ops.handle(op, st.obj, st.ctx)
    {:reply, result, %{st | obj: obj}}
  end

  defp reinit(st) do
    :telemetry.execute(
      [:tango, :device, :reinit],
      %{system_time: System.system_time()},
      %{object: st.obj.name, dev_class: st.obj.dev_class, mod: st.obj.mod}
    )

    {:reply, Tango.Reply.new(nil), %{st | obj: build_obj(st.opts)}}
  end

  # Build the object map from start opts: run the device's `init/1`, snapshot its
  # identity, cache its static introspection surface, and publish its identity to
  # the instance Registry. Reused verbatim for the explicit `Init` re-init (B5).
  defp build_obj(opts) do
    mod = Keyword.fetch!(opts, :device)
    state = mod.init(Keyword.get(opts, :device_args, []))
    mode = Tango.Device.introspection_mode(mod)

    obj = %{
      name: mod.name(state),
      type_id: Keyword.fetch!(opts, :type_id),
      dev_class: Keyword.fetch!(opts, :dev_class),
      mod: mod,
      state: state,
      # Static-introspection cache (B5, finding #9): for `:static` devices the
      # declared attribute/command surface is computed once here; `:dynamic`
      # devices carry the `:dynamic` sentinel and `Ops` calls the callbacks live.
      attrs: introspection_cache(mode, &Tango.Device.declared_attributes/2, mod, state),
      cmds: introspection_cache(mode, &Tango.Device.declared_commands/2, mod, state)
    }

    publish_identity(opts, obj)
    obj
  end

  defp introspection_cache(:static, fun, mod, state), do: fun.(mod, state)
  defp introspection_cache(:dynamic, _fun, _mod, _state), do: :dynamic

  # Publish this object's identity as its Registry value so the admin device can
  # report the *live* device list (and it stays accurate as devices come and go).
  # The process is already registered under `object_key` by the time this runs.
  defp publish_identity(opts, obj) do
    registry = Keyword.fetch!(opts, :registry)
    object_key = Keyword.fetch!(opts, :object_key)
    role = Keyword.get(opts, :role, :device)

    {_, _} =
      Registry.update_value(registry, object_key, fn _ ->
        %{name: obj.name, class: obj.dev_class, role: role, type_id: obj.type_id}
      end)
  end
end
