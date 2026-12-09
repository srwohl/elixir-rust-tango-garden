defmodule Tango.Wire.Tnp do
  @moduledoc """
  The TNP/1 lab wire profile: negotiate, open a canonical device, then dispatch
  explicit targets for `ping`, `_get_name`, `_get_status`, and commands declared
  as `DevVoid -> DevVarLongArray` with a one-element signed 32-bit result.

  Device names are resolved by the listener; opaque object keys remain local.
  The session runs on any connection that implements the `Tango.Transport` byte
  contract. It does not negotiate transport security.
  """
  @behaviour Tango.Wire

  alias Tango.{DevFailed, Fault, Op, Reply}
  alias Tango.Wire.Tnp.{Codec, Session}

  @dev_void 0
  @dev_var_long_array 11
  @dev_long_range -2_147_483_648..2_147_483_647
  @max_text_size Codec.max_frame() - 8 - 5

  @impl true
  def serve(conn, %{dispatch: dispatch} = context) do
    Session.serve(conn, context, &Codec.decode_core_request/1, &invoke(dispatch, &1, &2))
  end

  defp invoke(dispatch, target, "ping"), do: call(dispatch, %Op.Ping{target: target})
  defp invoke(dispatch, target, "_get_name"), do: call(dispatch, %Op.GetName{target: target})
  defp invoke(dispatch, target, "_get_status"), do: call(dispatch, %Op.GetStatus{target: target})

  defp invoke(dispatch, target, {:command_inout, command}) do
    # The kernel intercepts these case-insensitively, regardless of device metadata.
    # In particular, invoking Init would reset the device before we could reject its reply.
    if String.downcase(command) in ["init", "state", "status"] do
      {:error, "UnknownOperation"}
    else
      case dispatch.(%Op.CommandQuery{target: target, command: command}) do
        %Reply{payload: %{in_type: @dev_void, out_type: @dev_var_long_array}} ->
          call(dispatch, %Op.CommandInout{target: target, command: command, argin: nil})

        %Reply{} ->
          {:error, "Unsupported"}

        %Fault{kind: :user, exception: %DevFailed{errors: [%{reason: "API_CommandNotFound"} | _]}} ->
          {:error, "UnknownOperation"}

        %Fault{} = fault ->
          normalize_fault(fault)
      end
    end
  end

  defp invoke(_dispatch, _target, _operation), do: {:error, "UnknownOperation"}

  defp call(dispatch, op) do
    case dispatch.(op) do
      %Reply{payload: payload} -> normalize_reply(op, payload)
      %Fault{} = fault -> normalize_fault(fault)
    end
  end

  defp normalize_reply(%Op.Ping{}, nil), do: {:ok, :empty}

  defp normalize_reply(%mod{}, text)
       when mod in [Op.GetName, Op.GetStatus] and is_binary(text) and
              byte_size(text) <= @max_text_size do
    if String.valid?(text) and :binary.match(text, <<0>>) == :nomatch,
      do: {:ok, {:text, text}},
      else: {:error, "Unsupported"}
  end

  defp normalize_reply(%Op.CommandInout{}, {:dev_var_long_array, [value]} = reply)
       when is_integer(value) and value in @dev_long_range,
       do: {:ok, reply}

  defp normalize_reply(_op, _value), do: {:error, "Unsupported"}

  defp normalize_fault(%Fault{kind: :system, id: "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0"}),
    do: {:error, "DeviceNotHosted"}

  defp normalize_fault(%Fault{kind: :system, id: "IDL:omg.org/CORBA/BAD_OPERATION:1.0"}),
    do: {:error, "UnknownOperation"}

  defp normalize_fault(%Fault{
         kind: :user,
         exception: %DevFailed{errors: [%{reason: reason} | _]}
       }),
       do: {:error, reason}

  defp normalize_fault(%Fault{}), do: {:error, "DeviceError"}
end
