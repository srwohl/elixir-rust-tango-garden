defmodule Tango.Server.Admin do
  @moduledoc """
  The built-in `dserver/<Server>/<instance>` admin device for the phase-08 tree.

  Unlike the legacy `Tango.AdminDevice` (handed a static device list at boot), this
  one answers introspection from the *live* instance `Registry`
  (`QueryDevice`/`QueryClass`) and drives the B3 event/polling machinery: it owns no
  sockets or timers itself, it calls `Tango.Polling` (pollers) and
  `Tango.Event.ZmqBridge` (the ZMQ channel), both of which live *off the call path*.

  Command surface (cppTango `DServer`): `QueryDevice`, `QueryClass`,
  `ZmqEventSubscriptionChange`, `AddObjPolling`, `RemObjPolling`,
  `UpdObjPollingPeriod`, `DevPollStatus`, `StartPolling`, `StopPolling`. See
  `docs/09-findings-polling.md`.

  It is a plain `Tango.Device`, served by a `Tango.Device.Server` like any object.
  """
  use Tango.Device

  alias Tango.Polling

  @impl true
  def init(opts) do
    %{
      name: Keyword.fetch!(opts, :name),
      server_id: Keyword.fetch!(opts, :server_id),
      registry: Keyword.fetch!(opts, :registry),
      pcfg: Keyword.fetch!(opts, :pcfg),
      zmq_bridge: Keyword.fetch!(opts, :zmq_bridge)
    }
  end

  @impl true
  def name(s), do: s.name

  @impl true
  def dev_state(_s), do: :ON

  @impl true
  def status(_s), do: "The device server is ON"

  # Tango CmdArgType codes: DEV_VOID=0, DEV_STRING=8, DEVVAR_STRINGARRAY=16,
  # DEVVAR_LONGSTRINGARRAY=24.
  @impl true
  def commands(_s) do
    [
      cmd("DevPollStatus", 8, 16, "Device name", "Polling status"),
      cmd("QueryDevice", 0, 16, "none", "Device list"),
      cmd("QueryClass", 0, 16, "none", "Class list"),
      cmd("ZmqEventSubscriptionChange", 16, 24, "Event subscribe info", "Event rendezvous"),
      cmd("AddObjPolling", 24, 0, "Polling info", "none"),
      cmd("RemObjPolling", 16, 0, "Polling info", "none"),
      cmd("UpdObjPollingPeriod", 24, 0, "Polling info", "none"),
      cmd("StartPolling", 0, 0, "none", "none"),
      cmd("StopPolling", 0, 0, "none", "none")
    ]
  end

  @impl true
  def command_inout("QueryDevice", _argin, s) do
    names = s.registry |> live_devices() |> Enum.map(& &1.name) |> Enum.sort()
    {:ok, {:dev_var_string_array, names}, s}
  end

  def command_inout("QueryClass", _argin, s) do
    classes = s.registry |> live_devices() |> Enum.map(& &1.class) |> Enum.uniq() |> Enum.sort()
    {:ok, {:dev_var_string_array, classes}, s}
  end

  def command_inout("DevPollStatus", argin, s) do
    {:ok, {:dev_var_string_array, Polling.poll_status(s.pcfg, string_arg(argin))}, s}
  end

  # cppTango DServer::zmq_event_subscription_change. argin (DevVarStringArray) is
  # [device, attr/pipe, action, event_type, <tango lib release>, ...]. Ensure the
  # attribute is polled (so events flow off the call path) and the ZMQ sockets are
  # bound, then return the DevVarLongStringArray rendezvous the client SUBs with.
  def command_inout("ZmqEventSubscriptionChange", argin, s) do
    case string_list(argin) do
      # cppTango's EventConsumer first probes the event system with a single
      # "info" element (before any subscribe) to learn the ZMQ endpoints.
      [single] when is_binary(single) ->
        if String.downcase(single) == "info" do
          event_reply(Tango.Event.ZmqBridge.info(s.zmq_bridge), s)
        else
          {:error, subscription_args_error(), s}
        end

      [device, attribute, _action, event_type | _] ->
        with :ok <- Polling.ensure_attr_poller(s.pcfg, device, attribute),
             {:ok, reply} <-
               Tango.Event.ZmqBridge.subscribe(s.zmq_bridge, device, attribute, event_type) do
          {:ok, {:dev_var_long_string_array, reply}, s}
        else
          {:error, %Tango.DevFailed{} = failure} -> {:error, failure, s}
        end

      _ ->
        {:error, subscription_args_error(), s}
    end
  end

  defp event_reply({:ok, reply}, s), do: {:ok, {:dev_var_long_string_array, reply}, s}
  defp event_reply({:error, %Tango.DevFailed{} = failure}, s), do: {:error, failure, s}

  def command_inout("AddObjPolling", argin, s) do
    polling_lstring(argin, s, &Polling.add_obj_polling(s.pcfg, &1, &2, &3, &4))
  end

  def command_inout("UpdObjPollingPeriod", argin, s) do
    polling_lstring(argin, s, &Polling.upd_period(s.pcfg, &1, &2, &3, &4))
  end

  def command_inout("RemObjPolling", argin, s) do
    case string_list(argin) do
      [device, type, name | _] ->
        void_reply(Polling.rem_obj_polling(s.pcfg, device, obj_type(type), name), s)

      _ ->
        {:error, polling_args_error(), s}
    end
  end

  def command_inout("StartPolling", _argin, s) do
    Polling.start_polling(s.pcfg)
    {:ok, nil, s}
  end

  def command_inout("StopPolling", _argin, s) do
    Polling.stop_polling(s.pcfg)
    {:ok, nil, s}
  end

  def command_inout(cmd, _argin, s) do
    {:error,
     Tango.DevFailed.error(
       "API_CommandNotFound",
       "Admin command #{cmd} not found",
       "Tango.Server.Admin"
     ), s}
  end

  # ---- helpers -----------------------------------------------------------

  # The two long-string polling commands (Add/Upd) share argin shape and error
  # handling; only the Polling call differs (passed as a 4-arity closure).
  defp polling_lstring(argin, s, fun) do
    case long_string_arg(argin) do
      {[period | _], [device, type, name | _]} ->
        void_reply(fun.(device, obj_type(type), name, period), s)

      _ ->
        {:error, polling_args_error(), s}
    end
  end

  defp void_reply(:ok, s), do: {:ok, nil, s}
  defp void_reply({:error, %Tango.DevFailed{} = failure}, s), do: {:error, failure, s}

  defp cmd(name, in_type, out_type, in_desc, out_desc) do
    %{
      cmd_name: name,
      level: :OPERATOR,
      in_type: in_type,
      out_type: out_type,
      in_type_desc: in_desc,
      out_type_desc: out_desc
    }
  end

  defp obj_type(type) do
    case String.downcase(to_string(type)) do
      "command" -> :command
      _ -> :attribute
    end
  end

  defp string_list(%{value: list}) when is_list(list), do: list
  defp string_list(list) when is_list(list), do: list
  defp string_list(_), do: []

  defp string_arg(%{value: v}) when is_binary(v), do: v
  defp string_arg(v) when is_binary(v), do: v
  defp string_arg(_), do: ""

  defp long_string_arg(%{lvalue: l, svalue: sv}), do: {l, sv}
  defp long_string_arg(%{value: %{lvalue: l, svalue: sv}}), do: {l, sv}
  defp long_string_arg(_), do: {[], []}

  # The live application devices registered in this instance's Registry (every
  # `Tango.Device.Server` publishes `%{name, class, role}`; `role: :admin` objects
  # like this one are excluded).
  defp live_devices(registry) do
    registry
    |> Registry.select([{{:_, :_, :"$1"}, [], [:"$1"]}])
    |> Enum.filter(&match?(%{role: :device}, &1))
  end

  defp subscription_args_error do
    Tango.DevFailed.error(
      "API_WrongEventData",
      "ZmqEventSubscriptionChange expects [device, attr, action, event_type, ...]",
      "Tango.Server.Admin"
    )
  end

  defp polling_args_error do
    Tango.DevFailed.error(
      "API_WrongPollingData",
      "Polling command expects svalue=[device, type, name] (+ lvalue=[period_ms])",
      "Tango.Server.Admin"
    )
  end
end
