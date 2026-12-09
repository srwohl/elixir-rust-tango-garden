defmodule TangoGleam.Server.Device do
  @moduledoc false

  alias Tango.{CDR, DevError, DevFailed, DevState, Fault, MultiDevFailed, Op, Reply}
  alias Tango.Device.Ops
  alias TangoGleam.Scalar

  def validate(name, class, port, {:device, _, _, _, commands, attributes}, changes) do
    cond do
      not Regex.match?(~r/\A[A-Za-z0-9_-]+\/[A-Za-z0-9_-]+\/[A-Za-z0-9_-]+\z/, name) ->
        invalid("expected a domain/family/member device name")

      not valid_name?(class) ->
        invalid("expected a nonempty class name")

      port not in 0..65_535 ->
        invalid("port must be 0–65535")

      Enum.any?(
        attributes,
        &(elem(&1, 2) in [:void, :long_array, :string_array, :long_string_array])
      ) ->
        invalid("attributes must have a scalar type")

      not valid_names?(commands, ~w(state status init)) ->
        invalid("command names must be nonempty, unique, and not State, Status, or Init")

      not valid_names?(attributes, ~w(state status)) ->
        invalid("attribute names must be nonempty, unique, and not State or Status")

      changes != nil and not Enum.all?(changes, &Map.has_key?(by_name(attributes), fold(&1))) ->
        invalid("change events must name declared scalar attributes")

      true ->
        :ok
    end
  end

  def new(name, class, type_id, {:device, init, state, status, cmds, attrs}, context, changes) do
    callbacks = %{
      name: name,
      value: init.(),
      init: init,
      state: state,
      status: status,
      attrs: by_name(attrs),
      cmds: by_name(cmds),
      change_attrs: if(changes == nil, do: nil, else: Map.new(changes, &{fold(&1), true})),
      pending_changes: []
    }

    %{
      obj: %{
        name: name,
        type_id: type_id,
        dev_class: class,
        mod: __MODULE__,
        state: callbacks,
        attrs: Enum.map(attrs, &attribute_info/1),
        cmds: Enum.map(cmds, &command_info/1)
      },
      ctx: context
    }
  end

  def dispatch(%Op.CommandInout{command: command, argin: argin} = op, device) do
    state = device.obj.state

    case fold(command) do
      "init" when argin == {:ok, :void} ->
        {Reply.new(), put_in(device.obj.state.value, state.init.())}

      name when name in ["state", "status", "init"] and argin != {:ok, :void} ->
        {Fault.user(failure("API_IncompatibleCmdArgumentType", "#{command} expects DevVoid")),
         device}

      _ ->
        dispatch_ops(op, device)
    end
  end

  def dispatch(%Op.WriteAttributes{values: values}, device) do
    {state, errors} =
      values
      |> Enum.with_index()
      |> Enum.reduce({device.obj.state, []}, fn {attr, idx}, {state, errors} ->
        case write_attribute(attr, state) do
          {:ok, value} ->
            {%{state | value: value}, errors}

          {:error, %DevFailed{errors: errs}} ->
            {state, [%{name: attr.name, index_in_call: idx, errors: errs} | errors]}
        end
      end)

    reply =
      case errors do
        [] -> Reply.new()
        _ -> Fault.user(MultiDevFailed.new(Enum.reverse(errors)))
      end

    {reply, put_in(device.obj.state, state)}
  end

  def dispatch(%Op.ReadAttributes{names: names} = op, device) do
    canonical = Enum.map(names, &canonical_name(&1, device.obj.state.attrs))
    dispatch_ops(%{op | names: canonical}, device)
  end

  def dispatch(%Op.CommandQuery{command: name} = op, device) do
    canonical =
      case fold(name) do
        "state" -> "State"
        "status" -> "Status"
        "init" -> "Init"
        _ -> canonical_name(name, device.obj.state.cmds)
      end

    dispatch_ops(%{op | command: canonical}, device)
  end

  def dispatch(op, device), do: dispatch_ops(op, device)

  # Adapter for the existing, wire-neutral device operations. The object carries
  # this adapter and callback state; Gleam applications don't implement Elixir modules.
  def name(state), do: state.name
  def dev_state(state), do: state.state.(state.value) |> Scalar.state_code() |> DevState.atom()
  def status(state), do: state.status.(state.value)

  def command_inout(name, argin, state) do
    case Map.get(state.cmds, fold(name)) do
      {kind, _, input, output, run} ->
        with {:ok, value} <- command_input(argin, name, input),
             {:ok, {reply, next, changes}} <- run_command(kind, run, value, state.value),
             {:ok, wire} <- checked_output(reply, output, &Scalar.any/1),
             {:ok, samples} <- change_samples(changes, state) do
          {:ok, wire, %{state | value: next, pending_changes: samples}}
        else
          {:error, {:failure, reason, desc}} -> {:error, failure(reason, desc), state}
          {:error, %DevFailed{} = error} -> {:error, error, state}
        end

      nil ->
        {:error, failure("API_CommandNotFound", "Command #{name} not found"), state}
    end
  end

  def change_attributes(device), do: device.obj.state.change_attrs

  def take_changes(%{obj: %{state: %{pending_changes: samples}}} = device) do
    {samples, put_in(device.obj.state.pending_changes, [])}
  end

  defp run_command(:command, run, input, state) do
    with {:ok, {reply, next}} <- run.(input, state), do: {:ok, {reply, next, []}}
  end

  defp run_command(:command_with_events, run, input, state), do: run.(input, state)

  defp change_samples(_, %{change_attrs: nil}), do: {:ok, []}

  defp change_samples(changes, state) do
    now = System.os_time(:microsecond)
    timestamp = %{tv_sec: div(now, 1_000_000), tv_usec: rem(now, 1_000_000), tv_nsec: 0}

    changes
    |> Enum.reduce_while([], fn {:change, name, value}, samples ->
      key = fold(name)

      with true <- Map.has_key?(state.change_attrs, key),
           attr <- Map.fetch!(state.attrs, key),
           {:ok, {tag, union, raw}} <- checked_output(value, elem(attr, 2), &Scalar.input/1) do
        sample = %{
          name: elem(attr, 1),
          value: {union, [raw]},
          data_type: CDR.cmd_arg_code(tag),
          data_format: :SCALAR,
          quality: :ATTR_VALID,
          time: timestamp,
          r_dim: %{dim_x: 1, dim_y: 0},
          w_dim: %{dim_x: 0, dim_y: 0}
        }

        {:cont, [sample | samples]}
      else
        false ->
          {:halt, {:error, failure("API_AttrNotFound", "No change event declared for #{name}")}}

        {:error, _} = error ->
          {:halt, error}
      end
    end)
    |> case do
      samples when is_list(samples) -> {:ok, Enum.reverse(samples)}
      error -> error
    end
  end

  def read_attribute(name, state) do
    case Map.get(state.attrs, fold(name)) do
      nil ->
        {:error, failure("API_AttrNotFound", "Attribute #{name} not found")}

      attr ->
        read = elem(attr, 3)

        with {:ok, value} <- read.(state.value),
             {:ok, {_, _, raw}} <- checked_output(value, elem(attr, 2), &Scalar.input/1) do
          {:ok, raw}
        else
          {:error, {:failure, reason, desc}} -> {:error, failure(reason, desc)}
          {:error, %DevFailed{} = error} -> {:error, error}
        end
    end
  end

  defp write_attribute(attr, state) do
    case Map.get(state.attrs, fold(attr.name)) do
      {:read_write, _, type, _, write} ->
        with {:ok, value} <- write_input(attr, type) do
          case write.(value, state.value) do
            {:ok, next} -> {:ok, next}
            {:error, {:failure, reason, desc}} -> {:error, failure(reason, desc)}
          end
        end

      {:read_only, _, _, _} ->
        {:error, failure("API_AttrNotWritable", "Attribute #{attr.name} is read-only")}

      nil ->
        {:error, failure("API_AttrNotFound", "Attribute #{attr.name} not found")}
    end
  end

  # cppTango leaves the format unknown in write requests but supplies dimensions.
  defp write_input(
         %{data_format: format, w_dim: %{dim_x: 1, dim_y: 0}, value: %{type: union, value: raw}} =
           attr,
         expected
       )
       when format in [:SCALAR, :FMT_UNKNOWN] do
    with true <- match?([_], raw) or match?(<<_>>, raw),
         {:ok, value} <- Scalar.from_union(union, raw),
         true <- Scalar.kind(value) == expected do
      {:ok, value}
    else
      _ ->
        {:error, failure("API_IncompatibleAttrDataType", "Expected #{expected} for #{attr.name}")}
    end
  end

  defp write_input(attr, _),
    do:
      {:error, failure("API_IncompatibleAttrDataType", "Expected scalar value for #{attr.name}")}

  defp command_input({:ok, value}, name, expected) do
    if Scalar.kind(value) == expected,
      do: {:ok, value},
      else: {:error, failure("API_IncompatibleCmdArgumentType", "#{name} expects #{expected}")}
  end

  defp command_input({:error, {_, message}}, _, _),
    do: {:error, failure("API_IncompatibleCmdArgumentType", message)}

  defp checked_output(value, expected, convert) do
    with true <- Scalar.kind(value) == expected,
         {:ok, wire} <- convert.(value) do
      {:ok, wire}
    else
      _ ->
        {:error,
         failure("API_IncompatibleArgumentType", "Gleam callback must return #{expected}")}
    end
  end

  defp dispatch_ops(op, device) do
    {reply, obj} = Ops.handle(op, device.obj, device.ctx)
    {reply, %{device | obj: obj}}
  end

  defp command_info({_, name, input, output, _}) do
    %{cmd_name: name, in_type: arg_code(input), out_type: arg_code(output), level: :OPERATOR}
  end

  defp attribute_info(attr) do
    writable = if elem(attr, 0) == :read_write, do: :READ_WRITE, else: :READ

    %{
      name: elem(attr, 1),
      data_type: Scalar.tag(elem(attr, 2)),
      data_format: :SCALAR,
      writable: writable
    }
  end

  defp arg_code(:string_array), do: 16
  defp arg_code(:long_string_array), do: 17
  defp arg_code(kind), do: kind |> Scalar.tag() |> CDR.cmd_arg_code()
  defp fold(name), do: String.downcase(name)
  defp by_name(entries), do: Map.new(entries, &{fold(elem(&1, 1)), &1})

  defp canonical_name(name, entries) do
    case Map.get(entries, fold(name)) do
      nil -> name
      entry -> elem(entry, 1)
    end
  end

  defp valid_names?(entries, reserved) do
    names = Enum.map(entries, &elem(&1, 1))
    normalized = Enum.map(names, &fold/1)

    Enum.all?(names, &valid_name?/1) and
      length(names) == MapSet.size(MapSet.new(normalized)) and
      Enum.all?(normalized, &(&1 not in reserved))
  end

  defp valid_name?(name), do: name != "" and Scalar.valid_text?(name)
  defp invalid(message), do: {:error, {:invalid_config, message}}

  defp failure(reason, desc) do
    DevFailed.new([%DevError{reason: reason, desc: desc, origin: "tango/server", severity: :ERR}])
  end
end
