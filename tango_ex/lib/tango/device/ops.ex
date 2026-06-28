defmodule Tango.Device.Ops do
  @moduledoc """
  Per-object Tango operation logic for the BEAM-native runtime (phase 08).

  Wire-neutral since B1: `handle(op, obj, ctx)` takes a decoded `Tango.Op` and
  returns a `Tango.Reply`/`Tango.Fault` in **meaning terms** — never a byte, never
  a CDR call (that is the `Tango.Wire` adapter's job). It is an adapted fork of
  `Tango.DeviceServer`'s dispatch (the legacy server stays frozen as the reference
  oracle; see `docs/08-beam-me-up.md`), reshaped to a pure function of one
  resolved object:

    * `op`  — a `Tango.Op.*` struct with already-decoded values.
    * `obj` — `%{name, type_id, dev_class, mod, state}` for the one targeted
      object (the owning process was resolved by `Tango.Dispatch`, so there is no
      `objects` map and no central lock).
    * `ctx` — server-level context: `%{server_id, host, server_version, doc_url}`.

  Returns `{result, obj}` where `result` is a `Tango.Reply` or `Tango.Fault` and
  `obj` is the (possibly state-mutated) object the caller stores back.

  Events (`ZmqEventSubscriptionChange`) are deliberately absent — they move off the
  call path in B3. Until then a subscription request reaches the device's
  `command_inout/3` (the admin device answers `API_CommandNotFound`).
  """

  alias Tango.{AttrConfig, DevState, Fault, Op, Reply}

  @bad_operation "IDL:omg.org/CORBA/BAD_OPERATION:1.0"
  @all_attr "All attributes"

  @spec handle(Op.t(), map(), map()) :: {Reply.t() | Fault.t(), map()}
  def handle(%Op.Ping{}, obj, _ctx), do: {Reply.new(), obj}

  def handle(%Op.GetName{}, obj, _ctx), do: {Reply.new(obj.mod.name(obj.state)), obj}

  def handle(%Op.GetState{}, obj, _ctx), do: {Reply.new(obj.mod.dev_state(obj.state)), obj}

  def handle(%Op.GetStatus{}, obj, _ctx), do: {Reply.new(status(obj.mod, obj.state)), obj}

  def handle(%Op.GetAdmName{}, obj, ctx), do: {Reply.new("dserver/#{ctx.server_id}"), obj}

  def handle(%Op.Info{}, obj, ctx) do
    info = %{
      dev_class: obj.dev_class,
      server_id: ctx.server_id,
      host: ctx.host,
      server_version: ctx.server_version,
      doc_url: ctx.doc_url
    }

    {Reply.new(info), obj}
  end

  def handle(%Op.CommandInout{command: command, argin: argin}, obj, _ctx) do
    command_inout(command, argin, obj)
  end

  def handle(%Op.CommandListQuery{}, obj, _ctx), do: {Reply.new(device_commands(obj)), obj}

  def handle(%Op.CommandQuery{command: name}, obj, _ctx), do: command_query(name, obj)

  def handle(%Op.ReadAttributes{names: names}, obj, _ctx) do
    {Reply.new(Enum.map(names, &read_one_attribute(obj, &1))), obj}
  end

  def handle(%Op.WriteAttributes{values: values}, obj, _ctx), do: write_attributes(values, obj)

  def handle(%Op.GetAttributeConfig{names: names}, obj, _ctx) do
    get_attribute_config(names, obj)
  end

  # Device_5::get_pipe_config_5 -> PipeConfigList. We serve no pipes, so reply with
  # an empty sequence<PipeConfig> (like a pipe-less cppTango device) rather than a
  # CORBA BAD_OPERATION.
  def handle(%Op.GetPipeConfig{}, obj, _ctx), do: {Reply.new([]), obj}

  def handle(%Op.IsA{repo_id: repo_id}, obj, _ctx) do
    supported = [obj.type_id, "IDL:Tango/Device:1.0", "IDL:omg.org/CORBA/Object:1.0"]
    {Reply.new(repo_id in supported), obj}
  end

  def handle(%Op.NonExistent{}, obj, _ctx), do: {Reply.new(false), obj}

  def handle(%Op.Unknown{}, obj, _ctx), do: {Fault.system(@bad_operation), obj}

  # ---- command_inout -----------------------------------------------------

  defp command_inout(command, argin, obj) do
    case builtin_command(command, obj) do
      {:ok, argout} -> {Reply.new(argout), obj}
      :not_builtin -> dispatch_user_command(command, argin, obj)
    end
  end

  # State/Status/Init resolve from the device's own state, mirroring the
  # built-in commands/attributes cppTango serves on every device. `Init` is a
  # *lifecycle* op: `Tango.Device.Server` intercepts it to re-run the device's
  # `init/1` in place (B5), so this pure path is only the degenerate void reply if
  # `Ops` is ever driven without that holder.
  defp builtin_command(command, obj) do
    case String.downcase(command) do
      "state" -> {:ok, {:dev_state, DevState.code(obj.mod.dev_state(obj.state))}}
      "status" -> {:ok, status(obj.mod, obj.state)}
      "init" -> {:ok, nil}
      _ -> :not_builtin
    end
  end

  defp dispatch_user_command(command, argin, obj) do
    if function_exported?(obj.mod, :command_inout, 3) do
      case obj.mod.command_inout(command, argin, obj.state) do
        {:ok, argout, ds} ->
          {Reply.new(argout), %{obj | state: ds}}

        {:error, %Tango.DevFailed{} = failure, ds} ->
          {Fault.user(failure), %{obj | state: ds}}
      end
    else
      {Fault.user(command_not_found(command)), obj}
    end
  end

  # ---- command introspection ---------------------------------------------

  defp command_query(name, obj) do
    case Enum.find(device_commands(obj), &(&1.cmd_name == name)) do
      nil -> {Fault.user(command_not_found(name)), obj}
      cmd -> {Reply.new(cmd), obj}
    end
  end

  defp device_commands(obj) do
    resolved_commands(obj) ++ builtin_commands()
  end

  # State/Status/Init commands every Tango device exposes (cppTango adds these
  # automatically). Types: DEV_VOID=0, DEV_STRING=8, DEV_STATE=19.
  defp builtin_commands do
    [
      %{
        cmd_name: "State",
        level: :OPERATOR,
        in_type: 0,
        out_type: 19,
        in_type_desc: "none",
        out_type_desc: "Device state"
      },
      %{
        cmd_name: "Status",
        level: :OPERATOR,
        in_type: 0,
        out_type: 8,
        in_type_desc: "none",
        out_type_desc: "Device status"
      },
      %{
        cmd_name: "Init",
        level: :OPERATOR,
        in_type: 0,
        out_type: 0,
        in_type_desc: "none",
        out_type_desc: "none"
      }
    ]
  end

  # ---- attribute read ----------------------------------------------------

  defp read_one_attribute(obj, name) do
    case String.downcase(name) do
      "state" -> read_builtin_state(obj, name)
      "status" -> read_builtin_status(obj, name)
      _ -> read_declared_attribute(obj, name)
    end
  end

  # Built-in State attribute: DEVICE_STATE union carrier, DEV_STATE (19) type.
  defp read_builtin_state(obj, name) do
    code = Tango.DevState.code(obj.mod.dev_state(obj.state))

    attribute_value_5(name, {:ATT_DEV_STATE, code}, %{
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 19,
      r_dim: %{dim_x: 1, dim_y: 0}
    })
  end

  # Built-in Status attribute: a single DevString, DEV_STRING (8) type.
  defp read_builtin_status(obj, name) do
    attribute_value_5(name, {:ATT_STRING, [status(obj.mod, obj.state)]}, %{
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 8,
      r_dim: %{dim_x: 1, dim_y: 0}
    })
  end

  defp read_declared_attribute(obj, name) do
    spec = attribute_spec(obj, name)

    case read_attribute_value(obj, name) do
      {:ok, value} when spec != nil ->
        data_format = Map.get(spec, :data_format, :SCALAR)
        {list, dim_x, dim_y} = attr_payload(data_format, value)

        attribute_value_5(name, attr_union(spec.data_type, list), %{
          quality: :ATTR_VALID,
          data_format: data_format,
          # cppTango carries the Tango CmdArgType here (NOT the AttrValUnion
          # discriminator, which is encoded inside the union itself).
          data_type: Tango.CDR.cmd_arg_code(spec.data_type),
          r_dim: %{dim_x: dim_x, dim_y: dim_y}
        })

      other ->
        errors =
          case other do
            {:error, %Tango.DevFailed{errors: e}} -> e
            _ -> [unknown_attribute_error(name)]
          end

        attribute_value_5(name, {:ATT_NO_DATA, false}, %{
          quality: :ATTR_INVALID,
          data_format: :FMT_UNKNOWN,
          # Keep the configured CmdArgType when the attribute exists; DEV_VOID
          # (0) when the name is unknown.
          data_type: if(spec, do: Tango.CDR.cmd_arg_code(spec.data_type), else: 0),
          r_dim: %{dim_x: 0, dim_y: 0},
          err_list: errors
        })
    end
  end

  defp read_attribute_value(obj, name) do
    if function_exported?(obj.mod, :read_attribute, 2),
      do: obj.mod.read_attribute(name, obj.state),
      else: {:error, %Tango.DevFailed{}}
  end

  defp attribute_value_5(name, union, fields) do
    Map.merge(
      %{
        value: union,
        quality: :ATTR_VALID,
        data_format: :SCALAR,
        data_type: 5,
        time: now_timeval(),
        name: name,
        w_dim: %{dim_x: 0, dim_y: 0},
        err_list: []
      },
      Map.put(fields, :name, name)
    )
  end

  # ---- attribute write ---------------------------------------------------

  defp write_attributes(values, obj) do
    {obj, errors} =
      values
      |> Enum.with_index()
      |> Enum.reduce({obj, []}, fn {attr, idx}, {obj, errors} ->
        write_one_attribute(attr, idx, obj, errors)
      end)

    if errors == [] do
      {Reply.new(), obj}
    else
      {Fault.user(%Tango.MultiDevFailed{errors: Enum.reverse(errors)}), obj}
    end
  end

  defp write_one_attribute(attr, idx, obj, errors) do
    value = unwrap_union_value(attr.value)

    cond do
      not function_exported?(obj.mod, :write_attribute, 3) ->
        {obj, [named_error(attr.name, idx, unknown_attribute_error(attr.name)) | errors]}

      true ->
        case obj.mod.write_attribute(attr.name, value, obj.state) do
          {:ok, ds} ->
            {%{obj | state: ds}, errors}

          {:error, %Tango.DevFailed{errors: errs}, ds} ->
            {%{obj | state: ds}, [named_error_list(attr.name, idx, errs) | errors]}
        end
    end
  end

  defp unwrap_union_value(%{value: [single]}), do: single
  defp unwrap_union_value(%{value: list}), do: list
  defp unwrap_union_value(other), do: other

  # ---- attribute configuration (get_attribute_config_5 / _2) -------------

  defp get_attribute_config(names, obj) do
    specs = all_attribute_specs(obj)

    case resolve_config_specs(names, specs) do
      {:ok, wanted} ->
        {Reply.new(Enum.map(wanted, &AttrConfig.from_spec/1)), obj}

      {:error, missing} ->
        {Fault.user(attr_not_found(missing)), obj}
    end
  end

  defp resolve_config_specs(names, specs) do
    if names == [] or Enum.any?(names, &(&1 == @all_attr or &1 == @all_attr <> "_3")) do
      {:ok, specs}
    else
      Enum.reduce_while(names, {:ok, []}, fn name, {:ok, acc} ->
        case Enum.find(specs, &(String.downcase(&1.name) == String.downcase(name))) do
          nil -> {:halt, {:error, name}}
          spec -> {:cont, {:ok, [spec | acc]}}
        end
      end)
      |> case do
        {:ok, acc} -> {:ok, Enum.reverse(acc)}
        other -> other
      end
    end
  end

  # Device-declared attributes plus the State/Status attributes every Tango
  # device exposes (cppTango adds these automatically).
  defp all_attribute_specs(obj) do
    resolved_attributes(obj) ++ builtin_attribute_specs()
  end

  # The device's declared attribute/command surface: the cache
  # `Tango.Device.Server` computed at init for `:static` devices, or a live
  # callback call for `:dynamic` ones (and plain `@behaviour` devices).
  defp resolved_attributes(%{attrs: :dynamic} = obj),
    do: Tango.Device.declared_attributes(obj.mod, obj.state)

  defp resolved_attributes(%{attrs: attrs}), do: attrs

  defp resolved_commands(%{cmds: :dynamic} = obj),
    do: Tango.Device.declared_commands(obj.mod, obj.state)

  defp resolved_commands(%{cmds: cmds}), do: cmds

  defp builtin_attribute_specs do
    [
      %{name: "State", data_type: :dev_state, data_format: :SCALAR, writable: :READ},
      %{name: "Status", data_type: :dev_string, data_format: :SCALAR, writable: :READ}
    ]
  end

  defp attribute_spec(obj, name) do
    Enum.find(resolved_attributes(obj), &(&1.name == name))
  end

  # ---- attribute value helpers -------------------------------------------

  defp attr_union(:dev_boolean, v), do: {:ATT_BOOL, v}
  defp attr_union(:dev_short, v), do: {:ATT_SHORT, v}
  defp attr_union(:dev_long, v), do: {:ATT_LONG, v}
  defp attr_union(:dev_long64, v), do: {:ATT_LONG64, v}
  defp attr_union(:dev_float, v), do: {:ATT_FLOAT, v}
  defp attr_union(:dev_double, v), do: {:ATT_DOUBLE, v}
  defp attr_union(:dev_uchar, v), do: {:ATT_UCHAR, v}
  defp attr_union(:dev_ushort, v), do: {:ATT_USHORT, v}
  defp attr_union(:dev_ulong, v), do: {:ATT_ULONG, v}
  defp attr_union(:dev_ulong64, v), do: {:ATT_ULONG64, v}
  defp attr_union(:dev_string, v), do: {:ATT_STRING, v}
  defp attr_union(:dev_encoded, v), do: {:ATT_ENCODED, v}
  # DevEnum reads as a short ordinal (cppTango carries enum values in the SHORT
  # union member; the DEV_ENUM CmdArgType in `data_type` plus enum_labels in the
  # config tell the client to render them as labels).
  defp attr_union(:dev_enum, v), do: {:ATT_SHORT, v}
  # A declared DevState attribute spectrum: ATT_STATE carries a sequence of state
  # codes (the scalar built-in State uses DEVICE_STATE instead).
  defp attr_union(:dev_state, v), do: {:ATT_STATE, v}

  # Map a device-returned attribute value onto the wire payload + dimensions for
  # its data format. SCALAR -> single element (dim_x=1); SPECTRUM -> a flat list
  # (dim_x=len); IMAGE -> a row-major flat list with dim_x (width) and dim_y
  # (height), accepting either nested rows or {flat, dim_x, dim_y} / a map.
  defp attr_payload(:IMAGE, value), do: image_payload(value)

  defp attr_payload(_scalar_or_spectrum, value) do
    list = List.wrap(value)
    {list, length(list), 0}
  end

  defp image_payload(%{data: data, dim_x: x, dim_y: y}) when is_list(data), do: {data, x, y}
  defp image_payload({data, x, y}) when is_list(data), do: {data, x, y}

  defp image_payload(rows) when is_list(rows) do
    dim_y = length(rows)
    dim_x = if dim_y > 0, do: length(hd(rows)), else: 0
    {List.flatten(rows), dim_x, dim_y}
  end

  defp now_timeval do
    %{tv_sec: System.os_time(:second), tv_usec: 0, tv_nsec: 0}
  end

  # ---- error builders ----------------------------------------------------

  defp named_error(name, idx, %Tango.DevError{} = err) do
    %{name: name, index_in_call: idx, errors: [err]}
  end

  defp named_error_list(name, idx, errs) do
    %{name: name, index_in_call: idx, errors: errs}
  end

  defp unknown_attribute_error(name) do
    %Tango.DevError{
      reason: "API_AttrNotFound",
      severity: :ERR,
      desc: "Attribute #{name} not found",
      origin: "Tango.Device.Ops"
    }
  end

  defp attr_not_found(name) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_AttrNotFound",
        severity: :ERR,
        desc: "Attribute #{name} not found",
        origin: "Tango.Device.Ops"
      }
    ])
  end

  defp command_not_found(command) do
    Tango.DevFailed.new([
      %Tango.DevError{
        reason: "API_CommandNotFound",
        severity: :ERR,
        desc: "Command #{command} not found",
        origin: "Tango.Device.Ops"
      }
    ])
  end

  defp status(mod, ds) do
    if function_exported?(mod, :status, 1) do
      mod.status(ds)
    else
      "The device is in #{mod.dev_state(ds)} state."
    end
  end
end
