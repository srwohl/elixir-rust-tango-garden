defmodule Tango.AdminDevice do
  @moduledoc """
  The built-in Tango admin (a.k.a. `dserver`) device that `Tango.DeviceServer`
  serves alongside the application device(s).

  Every Tango device server exposes `dserver/<Server>/<instance>` (class
  `DServer`); stock clients connect to it for polling status, server
  introspection, and (later) event subscription. This is a minimal
  implementation: it answers the identity ops via the `Tango.Device` behaviour
  and a few admin commands.
  """
  @behaviour Tango.Device

  @impl true
  def init(opts) do
    %{
      name: Keyword.fetch!(opts, :name),
      server_id: Keyword.fetch!(opts, :server_id),
      devices: Keyword.get(opts, :devices, []),
      classes: Keyword.get(opts, :classes, [])
    }
  end

  @impl true
  def name(s), do: s.name

  @impl true
  def dev_state(_s), do: :ON

  @impl true
  def status(_s), do: "The device server is ON"

  # Tango CmdArgType codes used below: DEV_VOID=0, DEV_STRING=8,
  # DEVVAR_STRINGARRAY=16.
  @impl true
  def commands(_s) do
    [
      %{
        cmd_name: "DevPollStatus",
        level: :OPERATOR,
        in_type: 8,
        out_type: 16,
        in_type_desc: "Device name",
        out_type_desc: "Polling status"
      },
      %{
        cmd_name: "QueryDevice",
        level: :OPERATOR,
        in_type: 0,
        out_type: 16,
        in_type_desc: "none",
        out_type_desc: "Device list"
      },
      %{
        cmd_name: "QueryClass",
        level: :OPERATOR,
        in_type: 0,
        out_type: 16,
        in_type_desc: "none",
        out_type_desc: "Class list"
      }
    ]
  end

  @impl true
  # Polling status of a device: we poll nothing yet -> empty list.
  def command_inout("DevPollStatus", _argin, s), do: {:ok, {:dev_var_string_array, []}, s}

  # Server introspection commands a stock client / Jive may call.
  def command_inout("QueryDevice", _argin, s),
    do: {:ok, {:dev_var_string_array, s.devices}, s}

  def command_inout("QueryClass", _argin, s),
    do: {:ok, {:dev_var_string_array, s.classes}, s}

  def command_inout(cmd, _argin, s) do
    failure =
      Tango.DevFailed.new([
        %Tango.DevError{
          reason: "API_CommandNotFound",
          severity: :ERR,
          desc: "Admin command #{cmd} not found",
          origin: "Tango.AdminDevice"
        }
      ])

    {:error, failure, s}
  end
end
