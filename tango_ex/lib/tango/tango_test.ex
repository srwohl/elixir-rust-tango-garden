defmodule Tango.TangoTest do
  @moduledoc """
  A pure-Elixir reimplementation of cppTango's stock **TangoTest** device — the
  canonical "full surface" device every Tango site ships for client testing.

  It exercises the whole type × format matrix `Tango.DeviceServer` can serve:

    * **Commands** — an echo command per Tango type (`DevBoolean`, `DevShort`,
      `DevLong`, `DevFloat`, `DevDouble`, `DevUShort`, `DevULong`, `DevUChar`,
      `DevLong64`, `DevULong64`, `DevString`) and per array type
      (`DevVar{Char,Short,Long,Float,Double,UShort,ULong,Boolean,Long64,ULong64}Array`,
      `DevVar{String,LongString,DoubleString}Array`), plus `DevVoid` and a
      `SwitchStates` command that flips RUNNING↔FAULT.
    * **Attributes** — for every scalar type a `<type>_scalar` (READ_WRITE,
      memorized), a `<type>_scalar_ro` (READ), a `<type>_spectrum`
      (READ_WRITE), and a `<type>_image` (READ_WRITE); plus an `enum_scalar`
      (DevEnum with labels), an `encoded_scalar` (DevEncoded), and a `no_value`
      attribute that always raises, mirroring TangoTest.

  Writable attributes are *memorized* in the device state, so a write followed
  by a read round-trips — which is exactly what makes it a good interop oracle.
  """

  # `introspection: :static` (the default) lets `Tango.Device.Server` cache the
  # 46-entry attribute matrix and the command list once at init instead of this
  # device rebuilding them on every read/config/command query (B5, finding #9).
  use Tango.Device

  # ---- the type table (drives both attributes and per-type seeds) ----------

  # {meaning atom, TangoTest base name}. Order/coverage matches cppTango.
  @scalar_types [
    {:dev_boolean, "boolean"},
    {:dev_uchar, "uchar"},
    {:dev_short, "short"},
    {:dev_ushort, "ushort"},
    {:dev_long, "long"},
    {:dev_ulong, "ulong"},
    {:dev_long64, "long64"},
    {:dev_ulong64, "ulong64"},
    {:dev_float, "float"},
    {:dev_double, "double"},
    {:dev_string, "string"}
  ]

  @enum_labels ["RED", "GREEN", "BLUE"]

  # ---- commands: {name => {echo meaning atom, CmdArgType code}} ------------

  # Scalar echoes: argin is the bare decoded value.
  @scalar_cmds %{
    "DevBoolean" => {:dev_boolean, 1},
    "DevShort" => {:dev_short, 2},
    "DevLong" => {:dev_long, 3},
    "DevFloat" => {:dev_float, 4},
    "DevDouble" => {:dev_double, 5},
    "DevUShort" => {:dev_ushort, 6},
    "DevULong" => {:dev_ulong, 7},
    "DevString" => {:dev_string, 8},
    "DevUChar" => {:dev_uchar, 22},
    "DevLong64" => {:dev_long64, 23},
    "DevULong64" => {:dev_ulong64, 24}
  }

  # Sequence echoes: argin arrives as %{value: list} (or a binary for chars).
  @seq_cmds %{
    "DevVarCharArray" => {:dev_var_char_array, 9},
    "DevVarShortArray" => {:dev_var_short_array, 10},
    "DevVarLongArray" => {:dev_var_long_array, 11},
    "DevVarFloatArray" => {:dev_var_float_array, 12},
    "DevVarDoubleArray" => {:dev_var_double_array, 13},
    "DevVarUShortArray" => {:dev_var_ushort_array, 14},
    "DevVarULongArray" => {:dev_var_ulong_array, 15},
    "DevVarStringArray" => {:dev_var_string_array, 16},
    "DevVarBooleanArray" => {:dev_var_boolean_array, 21},
    "DevVarLong64Array" => {:dev_var_long64_array, 25},
    "DevVarULong64Array" => {:dev_var_ulong64_array, 26}
  }

  # Compound echoes: the two struct-valued DevVar*StringArray types.
  @ls_cmd {"DevVarLongStringArray", 17}
  @ds_cmd {"DevVarDoubleStringArray", 18}

  # ---- behaviour: identity -------------------------------------------------

  @impl true
  def init(opts) do
    %{
      name: Keyword.fetch!(opts, :name),
      dev_state: :RUNNING,
      mem: seed_memory(type_attrs())
    }
  end

  @impl true
  def name(s), do: s.name

  @impl true
  def dev_state(s), do: s.dev_state

  @impl true
  def status(s), do: "TangoTest (Elixir) is #{s.dev_state}."

  # ---- behaviour: commands -------------------------------------------------

  @impl true
  # Static (state-independent): `Tango.Device.Server` calls this once at init and
  # caches it (see `use Tango.Device` above).
  def commands(_s), do: build_commands()

  defp build_commands do
    scalar = for {name, {_t, code}} <- @scalar_cmds, do: cmd_info(name, code)
    seq = for {name, {_t, code}} <- @seq_cmds, do: cmd_info(name, code)

    [
      cmd_info("DevVoid", 0),
      cmd_info("SwitchStates", 0),
      cmd_info(elem(@ls_cmd, 0), elem(@ls_cmd, 1)),
      cmd_info(elem(@ds_cmd, 0), elem(@ds_cmd, 1))
      | scalar ++ seq
    ]
  end

  defp cmd_info(name, code) do
    %{
      cmd_name: name,
      level: :OPERATOR,
      in_type: code,
      out_type: code,
      in_type_desc: "Input " <> name,
      out_type_desc: "Echoed " <> name
    }
  end

  @impl true
  def command_inout("DevVoid", _argin, s), do: {:ok, nil, s}

  def command_inout("SwitchStates", _argin, s) do
    flipped = if s.dev_state == :RUNNING, do: :FAULT, else: :RUNNING
    {:ok, nil, %{s | dev_state: flipped}}
  end

  def command_inout(cmd, argin, s) do
    case echo(cmd, argin) do
      {:ok, argout} -> {:ok, argout, s}
      :unknown -> {:error, command_not_found(cmd), s}
    end
  end

  # Echo: rebuild the typed argout tuple `Tango.CDR.enc_any/2` expects from the
  # decoded argin (scalars arrive bare; sequences as %{value: …}; the two
  # *StringArray structs as %{lvalue|dvalue:, svalue:}).
  defp echo(cmd, argin) do
    cond do
      Map.has_key?(@scalar_cmds, cmd) ->
        {meaning, _code} = Map.fetch!(@scalar_cmds, cmd)
        {:ok, {meaning, argin}}

      Map.has_key?(@seq_cmds, cmd) ->
        {meaning, _code} = Map.fetch!(@seq_cmds, cmd)
        {:ok, {meaning, seq_payload(argin)}}

      cmd == elem(@ls_cmd, 0) ->
        {:ok,
         {:dev_var_long_string_array,
          %{lvalue: field(argin, :lvalue), svalue: field(argin, :svalue)}}}

      cmd == elem(@ds_cmd, 0) ->
        {:ok,
         {:dev_var_double_string_array,
          %{dvalue: field(argin, :dvalue), svalue: field(argin, :svalue)}}}

      true ->
        :unknown
    end
  end

  defp seq_payload(%{value: v}), do: v
  defp seq_payload(v), do: v

  defp field(map, key) when is_map(map), do: Map.get(map, key, [])
  defp field(_other, _key), do: []

  # ---- behaviour: attributes ----------------------------------------------

  @impl true
  def attributes(_s), do: type_attrs() ++ special_attrs()

  # Per scalar type: scalar (RW, memorized), scalar_ro (READ), spectrum (RW),
  # image (RW).
  defp type_attrs do
    Enum.flat_map(@scalar_types, fn {type, base} ->
      [
        %{
          name: "#{base}_scalar",
          data_type: type,
          data_format: :SCALAR,
          writable: :READ_WRITE,
          memorized: true
        },
        %{name: "#{base}_scalar_ro", data_type: type, data_format: :SCALAR, writable: :READ},
        %{
          name: "#{base}_spectrum",
          data_type: type,
          data_format: :SPECTRUM,
          writable: :READ_WRITE,
          max_dim_x: 4096
        },
        %{
          name: "#{base}_image",
          data_type: type,
          data_format: :IMAGE,
          writable: :READ_WRITE,
          max_dim_x: 256,
          max_dim_y: 256
        }
      ]
    end)
  end

  defp special_attrs do
    [
      %{
        name: "enum_scalar",
        data_type: :dev_enum,
        data_format: :SCALAR,
        writable: :READ_WRITE,
        enum_labels: @enum_labels
      },
      %{name: "encoded_scalar", data_type: :dev_encoded, data_format: :SCALAR, writable: :READ},
      %{name: "no_value", data_type: :dev_double, data_format: :SCALAR, writable: :READ}
    ]
  end

  @impl true
  # TangoTest's no_value attribute always throws — a stock client uses it to
  # check error propagation on reads.
  def read_attribute("no_value", _s) do
    {:error,
     Tango.DevFailed.error(
       "API_AttrValueNotSet",
       "Attribute no_value has never been set",
       "Tango.TangoTest"
     )}
  end

  def read_attribute(name, s) do
    case Map.fetch(s.mem, name) do
      {:ok, value} -> {:ok, value}
      :error -> {:error, attr_not_found(name)}
    end
  end

  @impl true
  def write_attribute(name, value, s) do
    cond do
      String.ends_with?(name, "_ro") ->
        {:error, read_only(name), s}

      Map.has_key?(s.mem, name) ->
        {:ok, %{s | mem: Map.put(s.mem, name, value)}}

      true ->
        {:error, attr_not_found(name), s}
    end
  end

  # ---- per-attribute seed values (the memorized defaults) ------------------

  defp seed_memory(type_attrs) do
    base = Map.new(type_attrs, fn spec -> {spec.name, seed_for(spec)} end)

    base
    |> Map.put("enum_scalar", 1)
    |> Map.put("encoded_scalar", %{encoded_format: "uint8", encoded_data: <<1, 2, 3, 4>>})
  end

  defp seed_for(%{data_format: :SCALAR, data_type: type}), do: scalar_seed(type)
  defp seed_for(%{data_format: :SPECTRUM, data_type: type}), do: spectrum_seed(type)
  defp seed_for(%{data_format: :IMAGE, data_type: type}), do: image_seed(type)

  defp scalar_seed(:dev_boolean), do: true
  defp scalar_seed(:dev_uchar), do: 200
  defp scalar_seed(:dev_short), do: -3
  defp scalar_seed(:dev_ushort), do: 3
  defp scalar_seed(:dev_long), do: 1000
  defp scalar_seed(:dev_ulong), do: 1000
  defp scalar_seed(:dev_long64), do: 100_000
  defp scalar_seed(:dev_ulong64), do: 100_000
  defp scalar_seed(:dev_float), do: 3.14
  defp scalar_seed(:dev_double), do: 3.14159
  defp scalar_seed(:dev_string), do: "test_string"

  defp spectrum_seed(:dev_boolean), do: [true, false, true]
  defp spectrum_seed(:dev_string), do: ["alpha", "beta", "gamma"]
  defp spectrum_seed(type) when type in [:dev_float, :dev_double], do: [1.0, 2.0, 3.0]
  defp spectrum_seed(_numeric), do: [1, 2, 3]

  defp image_seed(:dev_boolean), do: [[true, false], [false, true]]
  defp image_seed(:dev_string), do: [["a", "b"], ["c", "d"]]
  defp image_seed(type) when type in [:dev_float, :dev_double], do: [[1.0, 2.0], [3.0, 4.0]]
  defp image_seed(_numeric), do: [[1, 2], [3, 4]]

  # ---- errors --------------------------------------------------------------

  defp attr_not_found(name) do
    Tango.DevFailed.error("API_AttrNotFound", "Attribute #{name} not found", "Tango.TangoTest")
  end

  defp read_only(name) do
    Tango.DevFailed.error(
      "API_AttrNotWritable",
      "Attribute #{name} is read-only",
      "Tango.TangoTest"
    )
  end

  defp command_not_found(cmd) do
    Tango.DevFailed.error("API_CommandNotFound", "Command #{cmd} not found", "Tango.TangoTest")
  end
end
