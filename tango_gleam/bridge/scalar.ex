defmodule TangoGleam.Scalar do
  @moduledoc false

  # Gleam constructors are atoms or tagged tuples on the Erlang target.
  @scalars [
    {:boolean, :dev_boolean, :boolean, :ATT_BOOL, nil},
    {:short, :dev_short, :short, :ATT_SHORT, -32_768..32_767},
    {:long, :dev_long, :long, :ATT_LONG, -2_147_483_648..2_147_483_647},
    {:long64, :dev_long64, :longlong, :ATT_LONG64,
     -9_223_372_036_854_775_808..9_223_372_036_854_775_807},
    {:unsigned_short, :dev_ushort, :ushort, :ATT_USHORT, 0..65_535},
    {:unsigned_long, :dev_ulong, :ulong, :ATT_ULONG, 0..4_294_967_295},
    {:unsigned_long64, :dev_ulong64, :ulonglong, :ATT_ULONG64, 0..18_446_744_073_709_551_615},
    {:unsigned_char, :dev_uchar, :octet, :ATT_UCHAR, 0..255},
    {:float32, :dev_float, :float, :ATT_FLOAT, nil},
    {:float64, :dev_double, :double, :ATT_DOUBLE, nil},
    {:text, :dev_string, :string, :ATT_STRING, nil}
  ]

  @states {:on, :off, :close, :open, :insert, :extract, :moving, :standby, :fault, :init,
           :running, :alarm, :disable, :unknown}

  def state_from_code(code) when code >= 0 and code < tuple_size(@states),
    do: {:ok, elem(@states, code)}

  def state_from_code(code), do: error(:protocol_error, "unknown device state: #{code}")
  def state_code(state), do: @states |> Tuple.to_list() |> Enum.find_index(&(&1 == state))

  def kind(:void), do: :void
  def kind({tag, _}), do: tag
  def kind({:long_string_array, _, _}), do: :long_string_array

  def tag(:void), do: :dev_void
  def tag(:long_array), do: :dev_var_long_array
  def tag(kind), do: @scalars |> List.keyfind(kind, 0) |> elem(1)

  def any(:void), do: {:ok, :dev_void}

  def any({:long_array, longs}) do
    if Enum.all?(longs, &(&1 in -2_147_483_648..2_147_483_647)),
      do: {:ok, {:dev_var_long_array, longs}},
      else: error(:invalid_argument, "long array entries must fit in DevLong")
  end

  def any({:string_array, strings}) do
    if Enum.all?(strings, &valid_text?/1),
      do: {:ok, {:dev_var_string_array, strings}},
      else: error(:invalid_argument, "string array entries must be UTF-8 without NUL")
  end

  def any({:long_string_array, longs, strings}) do
    if Enum.all?(longs, &(&1 in -2_147_483_648..2_147_483_647)) and
         Enum.all?(strings, &valid_text?/1),
       do: {:ok, {:dev_var_long_string_array, %{lvalue: longs, svalue: strings}}},
       else: error(:invalid_argument, "invalid long/string array entry")
  end

  def any(value) do
    with {:ok, {tag, _, raw}} <- input(value), do: {:ok, {tag, raw}}
  end

  def input({kind, _}) when kind in [:long_array, :string_array],
    do: error(:unsupported, "only scalar attributes are supported")

  def input({:long_string_array, _, _}),
    do: error(:unsupported, "only scalar attributes are supported")

  def input({kind, value}) do
    {^kind, tag, _, union, range} = List.keyfind(@scalars, kind, 0)

    cond do
      range != nil and value not in range ->
        error(:invalid_argument, "#{kind} is out of range")

      kind == :text and not valid_text?(value) ->
        error(:invalid_argument, "text cannot contain NUL")

      kind == :float32 and abs(value) > 3.4028234663852886e38 ->
        error(:invalid_argument, "float32 is out of range")

      true ->
        {:ok, {tag, union, value}}
    end
  end

  def input(:void), do: error(:invalid_argument, "cannot write a void attribute")

  def from_any(:null, _), do: {:ok, :void}
  def from_any({:string, _}, value), do: from_any(:string, value)
  def from_any({:alias, _, _, type}, value), do: from_any(type, value)

  def from_any({:sequence, :long, _} = type, %{type: :dev_var_long_array, value: longs}),
    do: from_any(type, longs)

  def from_any({:sequence, :long, _}, longs) when is_list(longs), do: {:ok, {:long_array, longs}}

  def from_any({:sequence, {:string, _}, _} = type, %{type: :dev_var_string_array, value: strings}),
      do: from_any(type, strings)

  def from_any({:sequence, {:string, _}, _}, strings) when is_list(strings) do
    if Enum.all?(strings, &String.valid?/1),
      do: {:ok, {:string_array, strings}},
      else: error(:unsupported, "string array is not UTF-8")
  end

  def from_any({:struct, "IDL:Tango/DevVarLongStringArray:1.0", _, _}, %{
        lvalue: longs,
        svalue: strings
      }) do
    if Enum.all?(strings, &String.valid?/1),
      do: {:ok, {:long_string_array, longs, strings}},
      else: error(:unsupported, "string array is not UTF-8")
  end

  def from_any(type, value) do
    case List.keyfind(@scalars, type, 2) do
      {kind, _, _, _, _} -> decoded_scalar(kind, value)
      nil -> error(:unsupported, "unsupported command TypeCode: #{inspect(type)}")
    end
  end

  def from_union(:ATT_UCHAR, <<byte, _::binary>>), do: {:ok, {:unsigned_char, byte}}

  def from_union(union, raw) do
    case {List.keyfind(@scalars, union, 3), raw} do
      {{kind, _, _, _, _}, [value | _]} -> decoded_scalar(kind, value)
      {nil, _} -> error(:unsupported, "unsupported attribute type: #{inspect(union)}")
      _ -> error(:protocol_error, "unexpected scalar attribute payload")
    end
  end

  def decoded_text(bytes) when is_binary(bytes) do
    if String.valid?(bytes), do: {:ok, bytes}, else: error(:unsupported, "text is not UTF-8")
  end

  def decoded_text(_), do: error(:protocol_error, "unexpected text payload")

  def valid_text?(text), do: String.valid?(text) and not String.contains?(text, <<0>>)

  defp decoded_scalar(:text, value) do
    with {:ok, text} <- decoded_text(value), do: {:ok, {:text, text}}
  end

  defp decoded_scalar(:boolean, value) when is_boolean(value), do: {:ok, {:boolean, value}}

  defp decoded_scalar(kind, value) when kind in [:float32, :float64] and is_float(value),
    do: {:ok, {kind, value}}

  defp decoded_scalar(kind, value)
       when kind in [
              :short,
              :long,
              :long64,
              :unsigned_short,
              :unsigned_long,
              :unsigned_long64,
              :unsigned_char
            ] and
              is_integer(value),
       do: {:ok, {kind, value}}

  defp decoded_scalar(kind, _), do: error(:protocol_error, "unexpected payload for #{kind}")

  defp error(kind, details), do: {:error, {kind, details}}
end
