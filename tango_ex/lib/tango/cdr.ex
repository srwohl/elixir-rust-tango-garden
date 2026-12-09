defmodule Tango.CDR do
  @moduledoc """
  Pure-Elixir CORBA CDR codec — the "plain" marshalling road.

  CDR is the wire encoding used by both Tango transports we've proven out:
  GIOP/IIOP (Q2, via orber) and ZMQ events (S8). This module owns the bytes
  directly, with no orber/CORBA dependency.

  Alignment is relative to the start of the stream (offset 0). We emit
  little-endian; the byte order is signalled out-of-band (the ZMQ event's
  endian frame, or the GIOP message flags). Decoders take a byte order so they
  can read either endianness; encoders here are little-endian.

  Encode functions take the accumulator binary first and return the grown
  binary, so they pipe: `<<>> |> enc_long(1) |> enc_ulong(42)`.
  Decode functions take `(bin, offset)` and return `{value, new_offset}`.
  """

  @type acc :: binary()
  @type order :: :little | :big

  # ---- alignment ---------------------------------------------------------
  defp pad(size, n), do: rem(n - rem(size, n), n)

  @doc "Align the encode accumulator to an `n`-byte boundary with zero padding."
  def align(acc, n) do
    p = pad(byte_size(acc), n)
    <<acc::binary, 0::size(p * 8)>>
  end

  @doc """
  Encode a CDR fragment whose first output byte will land at `base_offset`.

  GIOP operation arguments are appended after a request header that is itself
  CDR encoded. Building the argument fragment with this helper keeps 8-byte
  values aligned to their final position in the full message.
  """
  def encode_at(base_offset, fun) when is_integer(base_offset) and base_offset >= 0 do
    prefix = :binary.copy(<<0>>, base_offset)
    encoded = fun.(prefix)
    binary_part(encoded, base_offset, byte_size(encoded) - base_offset)
  end

  defp dalign(off, n), do: off + pad(off, n)

  # ---- encoders (little-endian) -----------------------------------------
  def enc_octet(acc, v), do: <<acc::binary, v::8>>
  def enc_boolean(acc, b), do: enc_octet(acc, if(b, do: 1, else: 0))

  def enc_short(acc, v), do: <<align(acc, 2)::binary, v::little-signed-16>>
  def enc_ushort(acc, v), do: <<align(acc, 2)::binary, v::little-unsigned-16>>
  def enc_long(acc, v), do: <<align(acc, 4)::binary, v::little-signed-32>>
  def enc_ulong(acc, v), do: <<align(acc, 4)::binary, v::little-unsigned-32>>
  def enc_longlong(acc, v), do: <<align(acc, 8)::binary, v::little-signed-64>>
  def enc_ulonglong(acc, v), do: <<align(acc, 8)::binary, v::little-unsigned-64>>
  def enc_float(acc, v), do: <<align(acc, 4)::binary, v::little-float-32>>
  def enc_double(acc, v), do: <<align(acc, 8)::binary, v::little-float-64>>

  @doc "CDR string: ulong length (incl. NUL) + bytes + NUL terminator."
  def enc_string(acc, s) when is_binary(s) do
    body = <<s::binary, 0>>
    <<enc_ulong(acc, byte_size(body))::binary, body::binary>>
  end

  @doc "sequence<octet>/<char>: ulong length + raw bytes (no per-element align)."
  def enc_octet_seq(acc, bin) when is_binary(bin) do
    <<enc_ulong(acc, byte_size(bin))::binary, bin::binary>>
  end

  # DevUChar / DevVarCharArray payloads also arrive as a list of byte values
  # (e.g. an octet spectrum [1, 2, 3]); an octet sequence is just those bytes.
  def enc_octet_seq(acc, list) when is_list(list) do
    enc_octet_seq(acc, :erlang.list_to_binary(list))
  end

  @doc "Generic sequence: ulong length + each element via `fun.(acc, elem)`."
  def enc_seq(acc, elems, fun) when is_function(fun, 2) do
    Enum.reduce(elems, enc_ulong(acc, length(elems)), fn e, a -> fun.(a, e) end)
  end

  @doc "Encode sequence<long> (e.g. Tango DevVarLongArray)."
  def enc_long_seq(acc, longs), do: enc_seq(acc, longs, &enc_long/2)

  @doc "Encode sequence<string> (e.g. Tango DevVarStringArray)."
  def enc_string_seq(acc, strings), do: enc_seq(acc, strings, &enc_string/2)

  @doc "Encode sequence<double> (e.g. Tango DevVarDoubleArray)."
  def enc_double_seq(acc, doubles), do: enc_seq(acc, doubles, &enc_double/2)

  @doc "Encode a Tango DevSource enum."
  def enc_dev_source(acc, :DEV), do: enc_ulong(acc, 0)
  def enc_dev_source(acc, :CACHE), do: enc_ulong(acc, 1)
  def enc_dev_source(acc, :CACHE_DEV), do: enc_ulong(acc, 2)
  def enc_dev_source(acc, n) when is_integer(n), do: enc_ulong(acc, n)

  @doc "Encode a minimal Tango ClntIdent union using the CPP branch."
  def enc_clnt_ident_cpp(acc, value \\ 0), do: acc |> enc_ulong(0) |> enc_ulong(value)

  @doc "Encode a Tango DevEncoded struct body."
  def enc_dev_encoded(acc, %{encoded_format: format, encoded_data: data})
      when is_binary(format) and is_binary(data) do
    acc
    |> enc_string(format)
    |> enc_octet_seq(data)
  end

  def enc_dev_encoded(acc, {format, data}) when is_binary(format) and is_binary(data) do
    enc_dev_encoded(acc, %{encoded_format: format, encoded_data: data})
  end

  @doc "Encode a Tango DevError struct body."
  def enc_dev_error(acc, %Tango.DevError{} = error) do
    acc
    |> enc_string(error.reason)
    |> enc_err_severity(error.severity)
    |> enc_string(error.desc)
    |> enc_string(error.origin)
  end

  def enc_dev_error(acc, %{reason: reason, severity: severity, desc: desc, origin: origin}) do
    enc_dev_error(acc, %Tango.DevError{
      reason: reason,
      severity: severity,
      desc: desc,
      origin: origin
    })
  end

  @doc "Encode sequence<DevError>."
  def enc_dev_error_seq(acc, errors), do: enc_seq(acc, errors, &enc_dev_error/2)

  @doc "Encode a Tango DevFailed user-exception body."
  def enc_dev_failed_exception(acc, %Tango.DevFailed{errors: errors}) do
    acc
    |> enc_string("IDL:Tango/DevFailed:1.0")
    |> enc_dev_error_seq(errors)
  end

  @doc """
  Encode a CORBA system-exception body: repository id, minor code, and
  completion status (0 = COMPLETED_YES, 1 = NO, 2 = MAYBE).
  """
  def enc_system_exception(acc, repo_id, minor \\ 0, completion \\ 1) do
    acc
    |> enc_string(repo_id)
    |> enc_ulong(minor)
    |> enc_ulong(completion)
  end

  @doc "Encode a Tango NamedDevError struct body."
  def enc_named_dev_error(acc, %{name: name, index_in_call: index, errors: errors}) do
    acc
    |> enc_string(name)
    |> enc_long(index)
    |> enc_dev_error_seq(errors)
  end

  @doc "Encode a Tango NamedDevErrorList (sequence<NamedDevError>)."
  def enc_named_dev_error_seq(acc, errors), do: enc_seq(acc, errors, &enc_named_dev_error/2)

  @doc "Encode a Tango MultiDevFailed user-exception body."
  def enc_multi_dev_failed_exception(acc, %Tango.MultiDevFailed{errors: errors}) do
    acc
    |> enc_string("IDL:Tango/MultiDevFailed:1.0")
    |> enc_named_dev_error_seq(errors)
  end

  @doc "Encode a Tango AttrValUnion body for tests and future write paths."
  def enc_attr_val_union(acc, {:ATT_BOOL, values}),
    do: acc |> enc_ulong(0) |> enc_seq(values, &enc_boolean/2)

  def enc_attr_val_union(acc, {:ATT_SHORT, values}),
    do: acc |> enc_ulong(1) |> enc_seq(values, &enc_short/2)

  def enc_attr_val_union(acc, {:ATT_LONG, values}),
    do: acc |> enc_ulong(2) |> enc_long_seq(values)

  def enc_attr_val_union(acc, {:ATT_LONG64, values}),
    do: acc |> enc_ulong(3) |> enc_seq(values, &enc_longlong/2)

  def enc_attr_val_union(acc, {:ATT_FLOAT, values}),
    do: acc |> enc_ulong(4) |> enc_seq(values, &enc_float/2)

  def enc_attr_val_union(acc, {:ATT_DOUBLE, values}),
    do: acc |> enc_ulong(5) |> enc_double_seq(values)

  def enc_attr_val_union(acc, {:ATT_UCHAR, values}),
    do: acc |> enc_ulong(6) |> enc_octet_seq(values)

  def enc_attr_val_union(acc, {:ATT_USHORT, values}),
    do: acc |> enc_ulong(7) |> enc_seq(values, &enc_ushort/2)

  def enc_attr_val_union(acc, {:ATT_ULONG, values}),
    do: acc |> enc_ulong(8) |> enc_seq(values, &enc_ulong/2)

  def enc_attr_val_union(acc, {:ATT_ULONG64, values}),
    do: acc |> enc_ulong(9) |> enc_seq(values, &enc_ulonglong/2)

  def enc_attr_val_union(acc, {:ATT_STRING, values}),
    do: acc |> enc_ulong(10) |> enc_string_seq(values)

  # ATT_STATE (discriminator 11): a sequence<DevState> (spectrum of states),
  # each state encoded as an unsigned long. Distinct from DEVICE_STATE (12),
  # which carries a single scalar state.
  def enc_attr_val_union(acc, {:ATT_STATE, values}),
    do: acc |> enc_ulong(11) |> enc_seq(values, &enc_ulong/2)

  def enc_attr_val_union(acc, {:ATT_ENCODED, values}),
    do: acc |> enc_ulong(13) |> enc_seq(values, &enc_dev_encoded/2)

  # DEVICE_STATE (discriminator 12): a scalar DevState (enum encoded as ulong),
  # the carrier for reading the built-in State attribute.
  def enc_attr_val_union(acc, {:ATT_DEV_STATE, code}),
    do: acc |> enc_ulong(12) |> enc_ulong(code)

  def enc_attr_val_union(acc, {:ATT_NO_DATA, value}),
    do: acc |> enc_ulong(14) |> enc_boolean(value)

  @doc "Encode a Tango AttributeValue_5 struct body."
  def enc_attribute_value_5(acc, value) do
    acc
    |> enc_attr_val_union(Map.fetch!(value, :value))
    |> enc_attr_quality(Map.get(value, :quality, :ATTR_VALID))
    |> enc_attr_data_format(Map.get(value, :data_format, :SCALAR))
    |> enc_long(Map.fetch!(value, :data_type))
    |> enc_time_val(Map.get(value, :time, %{tv_sec: 0, tv_usec: 0, tv_nsec: 0}))
    |> enc_string(Map.fetch!(value, :name))
    |> enc_attribute_dim(Map.get(value, :r_dim, %{dim_x: 1, dim_y: 0}))
    |> enc_attribute_dim(Map.get(value, :w_dim, %{dim_x: 0, dim_y: 0}))
    |> enc_dev_error_seq(Map.get(value, :err_list, []))
  end

  @doc "Encode sequence<AttributeValue_5>."
  def enc_attribute_value_5_seq(acc, values), do: enc_seq(acc, values, &enc_attribute_value_5/2)

  @doc """
  Encode a Tango AttributeValue_4 struct body.

  Identical to AttributeValue_5 minus the `data_type` long field. This is the
  carrier used for the write side: `write_attributes_4` and the input of
  `write_read_attributes_4/_5` both take `AttributeValueList_4`.
  """
  def enc_attribute_value_4(acc, value) do
    acc
    |> enc_attr_val_union(Map.fetch!(value, :value))
    |> enc_attr_quality(Map.get(value, :quality, :ATTR_VALID))
    |> enc_attr_data_format(Map.get(value, :data_format, :SCALAR))
    |> enc_time_val(Map.get(value, :time, %{tv_sec: 0, tv_usec: 0, tv_nsec: 0}))
    |> enc_string(Map.fetch!(value, :name))
    |> enc_attribute_dim(Map.get(value, :r_dim, %{dim_x: 0, dim_y: 0}))
    |> enc_attribute_dim(Map.get(value, :w_dim, %{dim_x: 1, dim_y: 0}))
    |> enc_dev_error_seq(Map.get(value, :err_list, []))
  end

  @doc "Encode sequence<AttributeValue_4>."
  def enc_attribute_value_4_seq(acc, values), do: enc_seq(acc, values, &enc_attribute_value_4/2)

  @doc "Encode a Tango DevCmdInfo_2 struct body."
  def enc_dev_cmd_info_2(acc, value) do
    acc
    |> enc_string(Map.fetch!(value, :cmd_name))
    |> enc_disp_level(Map.get(value, :level, :OPERATOR))
    |> enc_long(Map.get(value, :cmd_tag, 0))
    |> enc_long(Map.fetch!(value, :in_type))
    |> enc_long(Map.fetch!(value, :out_type))
    |> enc_string(Map.get(value, :in_type_desc, ""))
    |> enc_string(Map.get(value, :out_type_desc, ""))
  end

  @doc "Encode sequence<DevCmdInfo_2>."
  def enc_dev_cmd_info_2_seq(acc, values), do: enc_seq(acc, values, &enc_dev_cmd_info_2/2)

  @doc """
  Encode a Tango `AttributeConfig_5` struct body (the reply element of
  `get_attribute_config_5`). Field order follows tango.idl exactly, including the
  nested `AttributeAlarm` and `EventProperties` structs and the trailing
  `extensions`/`sys_extensions` string sequences. The caller supplies a fully
  populated map (see `Tango.DeviceServer` for cppTango-faithful defaults).
  """
  def enc_attribute_config_5(acc, c) do
    acc
    |> enc_string(Map.fetch!(c, :name))
    |> enc_attr_write_type(Map.fetch!(c, :writable))
    |> enc_attr_data_format(Map.fetch!(c, :data_format))
    |> enc_long(config_data_type(Map.fetch!(c, :data_type)))
    |> enc_boolean(Map.fetch!(c, :memorized))
    |> enc_boolean(Map.fetch!(c, :mem_init))
    |> enc_long(Map.fetch!(c, :max_dim_x))
    |> enc_long(Map.fetch!(c, :max_dim_y))
    |> enc_string(Map.fetch!(c, :description))
    |> enc_string(Map.fetch!(c, :label))
    |> enc_string(Map.fetch!(c, :unit))
    |> enc_string(Map.fetch!(c, :standard_unit))
    |> enc_string(Map.fetch!(c, :display_unit))
    |> enc_string(Map.fetch!(c, :format))
    |> enc_string(Map.fetch!(c, :min_value))
    |> enc_string(Map.fetch!(c, :max_value))
    |> enc_string(Map.fetch!(c, :writable_attr_name))
    |> enc_disp_level(Map.fetch!(c, :level))
    |> enc_string(Map.fetch!(c, :root_attr_name))
    |> enc_string_seq(Map.fetch!(c, :enum_labels))
    |> enc_attribute_alarm(Map.fetch!(c, :att_alarm))
    |> enc_event_properties(Map.fetch!(c, :event_prop))
    |> enc_string_seq(Map.get(c, :extensions, []))
    |> enc_string_seq(Map.get(c, :sys_extensions, []))
  end

  @doc "Encode sequence<AttributeConfig_5>."
  def enc_attribute_config_5_seq(acc, values),
    do: enc_seq(acc, values, &enc_attribute_config_5/2)

  @doc """
  Encode a Tango `AttributeConfig_2` struct body (the reply element of the
  Device_2 `get_attribute_config_2`). Same descriptive fields as `_5` but flat:
  no memorized flags, `min_alarm`/`max_alarm` inline, no nested alarm/event/enum
  structs. Accepts the same map `Tango.DeviceServer` builds (alarms read from
  `:att_alarm`).
  """
  def enc_attribute_config_2(acc, c) do
    alarm = Map.get(c, :att_alarm, %{})

    acc
    |> enc_string(Map.fetch!(c, :name))
    |> enc_attr_write_type(Map.fetch!(c, :writable))
    |> enc_attr_data_format(Map.fetch!(c, :data_format))
    |> enc_long(config_data_type(Map.fetch!(c, :data_type)))
    |> enc_long(Map.fetch!(c, :max_dim_x))
    |> enc_long(Map.fetch!(c, :max_dim_y))
    |> enc_string(Map.fetch!(c, :description))
    |> enc_string(Map.fetch!(c, :label))
    |> enc_string(Map.fetch!(c, :unit))
    |> enc_string(Map.fetch!(c, :standard_unit))
    |> enc_string(Map.fetch!(c, :display_unit))
    |> enc_string(Map.fetch!(c, :format))
    |> enc_string(Map.fetch!(c, :min_value))
    |> enc_string(Map.fetch!(c, :max_value))
    |> enc_string(Map.get(alarm, :min_alarm, "Not specified"))
    |> enc_string(Map.get(alarm, :max_alarm, "Not specified"))
    |> enc_string(Map.fetch!(c, :writable_attr_name))
    |> enc_disp_level(Map.fetch!(c, :level))
    |> enc_string_seq(Map.get(c, :extensions, []))
  end

  @doc "Encode sequence<AttributeConfig_2>."
  def enc_attribute_config_2_seq(acc, values),
    do: enc_seq(acc, values, &enc_attribute_config_2/2)

  defp enc_attribute_alarm(acc, a) do
    acc
    |> enc_string(Map.fetch!(a, :min_alarm))
    |> enc_string(Map.fetch!(a, :max_alarm))
    |> enc_string(Map.fetch!(a, :min_warning))
    |> enc_string(Map.fetch!(a, :max_warning))
    |> enc_string(Map.fetch!(a, :delta_t))
    |> enc_string(Map.fetch!(a, :delta_val))
    |> enc_string_seq(Map.get(a, :extensions, []))
  end

  defp enc_event_properties(acc, e) do
    ch = Map.fetch!(e, :ch_event)
    per = Map.fetch!(e, :per_event)
    arch = Map.fetch!(e, :arch_event)

    acc
    # ChangeEventProp
    |> enc_string(Map.fetch!(ch, :rel_change))
    |> enc_string(Map.fetch!(ch, :abs_change))
    |> enc_string_seq(Map.get(ch, :extensions, []))
    # PeriodicEventProp
    |> enc_string(Map.fetch!(per, :period))
    |> enc_string_seq(Map.get(per, :extensions, []))
    # ArchiveEventProp
    |> enc_string(Map.fetch!(arch, :rel_change))
    |> enc_string(Map.fetch!(arch, :abs_change))
    |> enc_string(Map.fetch!(arch, :period))
    |> enc_string_seq(Map.get(arch, :extensions, []))
  end

  # Canonical config/value models carry data_type as a meaning atom (:dev_long);
  # tolerate a pre-projected integer too.
  defp config_data_type(dt) when is_atom(dt), do: cmd_arg_code(dt)
  defp config_data_type(dt) when is_integer(dt), do: dt

  defp enc_attr_write_type(acc, :READ), do: enc_ulong(acc, 0)
  defp enc_attr_write_type(acc, :READ_WITH_WRITE), do: enc_ulong(acc, 1)
  defp enc_attr_write_type(acc, :WRITE), do: enc_ulong(acc, 2)
  defp enc_attr_write_type(acc, :READ_WRITE), do: enc_ulong(acc, 3)
  defp enc_attr_write_type(acc, :WT_UNKNOWN), do: enc_ulong(acc, 4)
  defp enc_attr_write_type(acc, n) when is_integer(n), do: enc_ulong(acc, n)

  @doc "Encode a CORBA Any for one of the supported Tango command carriers."
  def enc_any(acc, :dev_void), do: enc_any_void(acc)
  def enc_any(acc, nil), do: enc_any_void(acc)

  def enc_any(acc, {:dev_boolean, value}) when is_boolean(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_boolean))
    |> enc_boolean(value)
  end

  def enc_any(acc, {:dev_short, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_short))
    |> enc_short(value)
  end

  def enc_any(acc, {:dev_long, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_long))
    |> enc_long(value)
  end

  def enc_any(acc, {:dev_float, value}) when is_number(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_float))
    |> enc_float(value)
  end

  def enc_any(acc, {:dev_double, value}) when is_number(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_double))
    |> enc_double(value)
  end

  def enc_any(acc, {:dev_string, value}) when is_binary(value), do: enc_any_string(acc, value)

  def enc_any(acc, {:dev_ushort, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_ushort))
    |> enc_ushort(value)
  end

  def enc_any(acc, {:dev_ulong, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_ulong))
    |> enc_ulong(value)
  end

  def enc_any(acc, {:dev_uchar, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_uchar))
    |> enc_octet(value)
  end

  def enc_any(acc, {:dev_long64, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_long64))
    |> enc_longlong(value)
  end

  def enc_any(acc, {:dev_ulong64, value}) when is_integer(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_ulong64))
    |> enc_ulonglong(value)
  end

  def enc_any(acc, {:dev_state, code}) when is_integer(code) do
    acc
    |> enc_typecode(dev_state_tc())
    |> enc_ulong(code)
  end

  def enc_any(acc, {:dev_var_string_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_string_array))
    |> enc_string_seq(value)
  end

  def enc_any(acc, {:dev_var_short_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_short_array))
    |> enc_seq(value, &enc_short/2)
  end

  def enc_any(acc, {:dev_var_long_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_long_array))
    |> enc_long_seq(value)
  end

  def enc_any(acc, {:dev_var_ushort_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_ushort_array))
    |> enc_seq(value, &enc_ushort/2)
  end

  def enc_any(acc, {:dev_var_ulong_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_ulong_array))
    |> enc_seq(value, &enc_ulong/2)
  end

  def enc_any(acc, {:dev_var_long64_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_long64_array))
    |> enc_seq(value, &enc_longlong/2)
  end

  def enc_any(acc, {:dev_var_ulong64_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_ulong64_array))
    |> enc_seq(value, &enc_ulonglong/2)
  end

  def enc_any(acc, {:dev_var_float_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_float_array))
    |> enc_seq(value, &enc_float/2)
  end

  def enc_any(acc, {:dev_var_boolean_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_boolean_array))
    |> enc_seq(value, &enc_boolean/2)
  end

  def enc_any(acc, {:dev_var_double_array, value}) when is_list(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_double_array))
    |> enc_double_seq(value)
  end

  def enc_any(acc, {:dev_var_char_array, value}) when is_binary(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_var_char_array))
    |> enc_octet_seq(value)
  end

  def enc_any(acc, {:dev_var_char_array, value}) when is_list(value) do
    enc_any(acc, {:dev_var_char_array, :erlang.list_to_binary(value)})
  end

  def enc_any(acc, {:dev_encoded, value}) do
    acc
    |> enc_typecode(dev_encoded_tc())
    |> enc_dev_encoded(value)
  end

  def enc_any(acc, {:dev_var_long_string_array, %{lvalue: _, svalue: _} = value}) do
    enc_any_dev_var_long_string_array(acc, value)
  end

  def enc_any(acc, {:dev_var_double_string_array, %{dvalue: dvalue, svalue: svalue}}) do
    acc
    |> enc_typecode(dev_var_double_string_array_tc())
    |> enc_double_seq(dvalue)
    |> enc_string_seq(svalue)
  end

  @doc "Encode a minimal CORBA Any carrying a DevString/string."
  def enc_any_string(acc, value) when is_binary(value) do
    acc
    |> enc_typecode(tango_alias_tc(:dev_string))
    |> enc_string(value)
  end

  @doc "Encode a minimal CORBA Any carrying DevVoid."
  def enc_any_void(acc), do: enc_typecode(acc, :null)

  @doc "Encode a minimal CORBA Any carrying Tango::DevVarLongStringArray."
  def enc_any_dev_var_long_string_array(acc, %{lvalue: lvalue, svalue: svalue}) do
    acc
    |> enc_typecode(dev_var_long_string_array_tc())
    |> enc_long_seq(lvalue)
    |> enc_string_seq(svalue)
  end

  # The closed, ordered set of CORBA Any carrier tags Tango uses. This is the
  # single source the Rust `TangoAny` projection is generated from: the variant
  # set here, and `any_typecode_bytes/1` below for each variant's wire TypeCode.
  @any_tags ~w(dev_void dev_boolean dev_short dev_long dev_float dev_double
               dev_ushort dev_ulong dev_uchar dev_long64 dev_ulong64 dev_string
               dev_state dev_encoded dev_var_string_array dev_var_short_array
               dev_var_long_array dev_var_ushort_array dev_var_ulong_array
               dev_var_long64_array dev_var_ulong64_array dev_var_float_array
               dev_var_boolean_array dev_var_double_array dev_var_char_array
               dev_var_long_string_array dev_var_double_string_array)a

  @doc "The closed, ordered set of CORBA Any carrier tags Tango uses."
  def any_tags, do: @any_tags

  @doc """
  The exact CDR TypeCode prefix `enc_any/2` writes for `tag` — the bytes that
  precede the payload value, computed from offset 0 (4-aligned). The Rust
  `TangoAny` projection emits these as per-variant constants and matches the
  consumed TypeCode against them to recover the variant on decode, so the
  projection cannot drift from `enc_any/2`.
  """
  def any_typecode_bytes(:dev_void), do: enc_typecode(<<>>, :null)
  def any_typecode_bytes(:dev_state), do: enc_typecode(<<>>, dev_state_tc())
  def any_typecode_bytes(:dev_encoded), do: enc_typecode(<<>>, dev_encoded_tc())

  def any_typecode_bytes(:dev_var_long_string_array),
    do: enc_typecode(<<>>, dev_var_long_string_array_tc())

  def any_typecode_bytes(:dev_var_double_string_array),
    do: enc_typecode(<<>>, dev_var_double_string_array_tc())

  def any_typecode_bytes(tag) when tag in @any_tags,
    do: enc_typecode(<<>>, tango_alias_tc(tag))

  @doc """
  The CORBA repository id of a carrier's `Any` TypeCode — its *stable identity*,
  the same source `any_typecode_bytes/1` builds from. `nil` for `:dev_void` (the
  `tk_null` carrier has no repo id). Native backends discriminate an incoming
  `Any` on this rather than the whole TypeCode byte string, so a foreign
  encoder's semantically-equal-but-not-byte-identical TypeCode still resolves.
  """
  def any_repo_id(:dev_void), do: nil
  def any_repo_id(:dev_state), do: repo_of(dev_state_tc())
  def any_repo_id(:dev_encoded), do: repo_of(dev_encoded_tc())
  def any_repo_id(:dev_var_long_string_array), do: repo_of(dev_var_long_string_array_tc())
  def any_repo_id(:dev_var_double_string_array), do: repo_of(dev_var_double_string_array_tc())
  def any_repo_id(tag) when tag in @any_tags, do: repo_of(tango_alias_tc(tag))

  defp repo_of({:alias, repo_id, _name, _aliased}), do: repo_id
  defp repo_of({:enum, repo_id, _name, _members}), do: repo_id
  defp repo_of({:struct, repo_id, _name, _members}), do: repo_id

  # ---- decoders (byte order given) --------------------------------------
  def dec_octet(bin, off) do
    <<_::binary-size(off), v::8, _::binary>> = bin
    {v, off + 1}
  end

  def dec_boolean(bin, off) do
    {v, o} = dec_octet(bin, off)
    {v != 0, o}
  end

  def dec_ushort(bin, off, order \\ :little) do
    o = dalign(off, 2)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-unsigned-16, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-unsigned-16, _::binary>> = bin
          x
      end

    {v, o + 2}
  end

  def dec_short(bin, off, order \\ :little) do
    o = dalign(off, 2)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-signed-16, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-signed-16, _::binary>> = bin
          x
      end

    {v, o + 2}
  end

  def dec_ulong(bin, off, order \\ :little) do
    o = dalign(off, 4)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-unsigned-32, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-unsigned-32, _::binary>> = bin
          x
      end

    {v, o + 4}
  end

  def dec_long(bin, off, order \\ :little) do
    o = dalign(off, 4)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-signed-32, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-signed-32, _::binary>> = bin
          x
      end

    {v, o + 4}
  end

  def dec_longlong(bin, off, order \\ :little) do
    o = dalign(off, 8)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-signed-64, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-signed-64, _::binary>> = bin
          x
      end

    {v, o + 8}
  end

  def dec_ulonglong(bin, off, order \\ :little) do
    o = dalign(off, 8)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-unsigned-64, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-unsigned-64, _::binary>> = bin
          x
      end

    {v, o + 8}
  end

  def dec_float(bin, off, order \\ :little) do
    o = dalign(off, 4)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-float-32, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-float-32, _::binary>> = bin
          x
      end

    {v, o + 4}
  end

  def dec_double(bin, off, order \\ :little) do
    o = dalign(off, 8)

    v =
      case order do
        :little ->
          <<_::binary-size(o), x::little-float-64, _::binary>> = bin
          x

        :big ->
          <<_::binary-size(o), x::big-float-64, _::binary>> = bin
          x
      end

    {v, o + 8}
  end

  @doc """
  Decode a CDR string; returns the bytes WITHOUT the NUL terminator.

  A length of 0 (which omniORB emits for an empty repository id in corbaloc-
  derived IORs) decodes to `""` with no string bytes consumed.
  """
  def dec_string(bin, off, order \\ :little) do
    case dec_ulong(bin, off, order) do
      {0, o} -> {"", o}
      {len, o} -> {binary_part(bin, o, len - 1), o + len}
    end
  end

  @doc "Decode sequence<octet>: returns the raw bytes."
  def dec_octet_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    {binary_part(bin, o, len), o + len}
  end

  @doc "Decode sequence<long>: returns `{list_of_ints, new_offset}`."
  def dec_long_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_long(bin, acc_off, order) end)
  end

  def dec_boolean_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_boolean(bin, acc_off) end)
  end

  def dec_short_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_short(bin, acc_off, order) end)
  end

  def dec_longlong_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_longlong(bin, acc_off, order) end)
  end

  def dec_float_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_float(bin, acc_off, order) end)
  end

  def dec_ushort_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_ushort(bin, acc_off, order) end)
  end

  def dec_ulong_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_ulong(bin, acc_off, order) end)
  end

  def dec_ulonglong_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_ulonglong(bin, acc_off, order) end)
  end

  @doc "Decode sequence<string>: returns `{list_of_strings, new_offset}`."
  def dec_string_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_string(bin, acc_off, order) end)
  end

  @doc "Decode sequence<double>: returns `{list_of_floats, new_offset}`."
  def dec_double_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_double(bin, acc_off, order) end)
  end

  @doc "Decode a Tango DevError struct body."
  def dec_dev_error(bin, off, order \\ :little) do
    {reason, o} = dec_string(bin, off, order)
    {severity, o} = dec_err_severity(bin, o, order)
    {desc, o} = dec_string(bin, o, order)
    {origin, o} = dec_string(bin, o, order)

    {%Tango.DevError{reason: reason, severity: severity, desc: desc, origin: origin}, o}
  end

  @doc "Decode sequence<DevError>."
  def dec_dev_error_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_dev_error(bin, acc_off, order) end)
  end

  @doc "Decode a Tango NamedDevError struct body."
  def dec_named_dev_error(bin, off, order \\ :little) do
    {name, o} = dec_string(bin, off, order)
    {index_in_call, o} = dec_long(bin, o, order)
    {errors, o} = dec_dev_error_seq(bin, o, order)

    {%{name: name, index_in_call: index_in_call, errors: errors}, o}
  end

  @doc "Decode a Tango NamedDevErrorList (sequence<NamedDevError>)."
  def dec_named_dev_error_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_named_dev_error(bin, acc_off, order) end)
  end

  @doc "Decode a Tango AttrValUnion body."
  def dec_attr_val_union(bin, off, order \\ :little) do
    {data_type, o} = dec_attribute_data_type(bin, off, order)

    case data_type do
      :ATT_BOOL -> dec_attr_union_value(bin, o, order, data_type, &dec_boolean_seq/3)
      :ATT_SHORT -> dec_attr_union_value(bin, o, order, data_type, &dec_short_seq/3)
      :ATT_LONG -> dec_attr_union_value(bin, o, order, data_type, &dec_long_seq/3)
      :ATT_LONG64 -> dec_attr_union_value(bin, o, order, data_type, &dec_longlong_seq/3)
      :ATT_FLOAT -> dec_attr_union_value(bin, o, order, data_type, &dec_float_seq/3)
      :ATT_DOUBLE -> dec_attr_union_value(bin, o, order, data_type, &dec_double_seq/3)
      :ATT_UCHAR -> dec_attr_union_value(bin, o, order, data_type, &dec_octet_seq/3)
      :ATT_USHORT -> dec_attr_union_value(bin, o, order, data_type, &dec_ushort_seq/3)
      :ATT_ULONG -> dec_attr_union_value(bin, o, order, data_type, &dec_ulong_seq/3)
      :ATT_ULONG64 -> dec_attr_union_value(bin, o, order, data_type, &dec_ulonglong_seq/3)
      :ATT_STRING -> dec_attr_union_value(bin, o, order, data_type, &dec_string_seq/3)
      :ATT_STATE -> dec_attr_union_value(bin, o, order, data_type, &dec_dev_state_seq/3)
      :DEVICE_STATE -> dec_attr_union_value(bin, o, order, data_type, &dec_dev_state_value/3)
      :ATT_ENCODED -> dec_attr_union_value(bin, o, order, data_type, &dec_dev_encoded_seq/3)
      :ATT_NO_DATA -> dec_attr_union_value(bin, o, order, data_type, &dec_boolean_value/3)
      {:unknown_attribute_data_type, _} -> {%{type: data_type, value: :unsupported}, o}
    end
  end

  @doc "Decode a Tango AttributeValue_5 struct body."
  def dec_attribute_value_5(bin, off, order \\ :little) do
    {value, o} = dec_attr_val_union(bin, off, order)
    {quality, o} = dec_attr_quality(bin, o, order)
    {data_format, o} = dec_attr_data_format(bin, o, order)
    {data_type, o} = dec_long(bin, o, order)
    {time, o} = dec_time_val(bin, o, order)
    {name, o} = dec_string(bin, o, order)
    {r_dim, o} = dec_attribute_dim(bin, o, order)
    {w_dim, o} = dec_attribute_dim(bin, o, order)
    {err_list, o} = dec_dev_error_seq(bin, o, order)

    {%{
       type: :attribute_value_5,
       value: value,
       quality: quality,
       data_format: data_format,
       # The struct `data_type` is a Tango CmdArgType (cppTango), distinct from
       # the AttrValUnion discriminator decoded inside `value`.
       data_type: cmd_arg_type(data_type),
       time: time,
       name: name,
       r_dim: r_dim,
       w_dim: w_dim,
       err_list: err_list
     }, o}
  end

  @doc "Decode sequence<AttributeValue_5>."
  def dec_attribute_value_5_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_attribute_value_5(bin, acc_off, order) end)
  end

  @doc """
  Decode a Tango AttributeValue_4 struct body (Device_4 `read_attributes_4`).

  Identical to AttributeValue_5 minus the `data_type` long field.
  """
  def dec_attribute_value_4(bin, off, order \\ :little) do
    {value, o} = dec_attr_val_union(bin, off, order)
    {quality, o} = dec_attr_quality(bin, o, order)
    {data_format, o} = dec_attr_data_format(bin, o, order)
    {time, o} = dec_time_val(bin, o, order)
    {name, o} = dec_string(bin, o, order)
    {r_dim, o} = dec_attribute_dim(bin, o, order)
    {w_dim, o} = dec_attribute_dim(bin, o, order)
    {err_list, o} = dec_dev_error_seq(bin, o, order)

    {%{
       type: :attribute_value_4,
       value: value,
       quality: quality,
       data_format: data_format,
       time: time,
       name: name,
       r_dim: r_dim,
       w_dim: w_dim,
       err_list: err_list
     }, o}
  end

  @doc "Decode sequence<AttributeValue_4>."
  def dec_attribute_value_4_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_attribute_value_4(bin, acc_off, order) end)
  end

  @doc "Decode sequence<DevCmdInfo> from `command_list_query`."
  def dec_dev_cmd_info_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_dev_cmd_info(bin, acc_off, order) end)
  end

  @doc "Decode sequence<DevCmdInfo_2> from `command_list_query_2`."
  def dec_dev_cmd_info_2_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_dev_cmd_info_2(bin, acc_off, order) end)
  end

  @doc "Decode sequence<AttributeConfig_5> from `get_attribute_config_5`."
  def dec_attribute_config_5_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)

    Enum.map_reduce(1..len//1, o, fn _, acc_off ->
      dec_attribute_config_5(bin, acc_off, order)
    end)
  end

  @doc "Decode sequence<AttributeConfig_2> from `get_attribute_config_2`."
  def dec_attribute_config_2_seq(bin, off, order \\ :little) do
    {len, o} = dec_ulong(bin, off, order)

    Enum.map_reduce(1..len//1, o, fn _, acc_off ->
      dec_attribute_config_2(bin, acc_off, order)
    end)
  end

  @doc "Decode a Tango AttributeConfig_5 struct body."
  def dec_attribute_config_5(bin, off, order \\ :little) do
    {name, o} = dec_string(bin, off, order)
    {writable, o} = dec_attr_write_type(bin, o, order)
    {data_format, o} = dec_attr_data_format(bin, o, order)
    {data_type, o} = dec_long(bin, o, order)
    {memorized, o} = dec_boolean(bin, o)
    {mem_init, o} = dec_boolean(bin, o)
    {max_dim_x, o} = dec_long(bin, o, order)
    {max_dim_y, o} = dec_long(bin, o, order)
    {description, o} = dec_string(bin, o, order)
    {label, o} = dec_string(bin, o, order)
    {unit, o} = dec_string(bin, o, order)
    {standard_unit, o} = dec_string(bin, o, order)
    {display_unit, o} = dec_string(bin, o, order)
    {format, o} = dec_string(bin, o, order)
    {min_value, o} = dec_string(bin, o, order)
    {max_value, o} = dec_string(bin, o, order)
    {writable_attr_name, o} = dec_string(bin, o, order)
    {level, o} = dec_disp_level(bin, o, order)
    {root_attr_name, o} = dec_string(bin, o, order)
    {enum_labels, o} = dec_string_seq(bin, o, order)
    {att_alarm, o} = dec_attribute_alarm(bin, o, order)
    {event_prop, o} = dec_event_properties(bin, o, order)
    {extensions, o} = dec_string_seq(bin, o, order)
    {sys_extensions, o} = dec_string_seq(bin, o, order)

    {%{
       type: :attribute_config_5,
       name: name,
       writable: writable,
       data_format: data_format,
       data_type: cmd_arg_type(data_type),
       memorized: memorized,
       mem_init: mem_init,
       max_dim_x: max_dim_x,
       max_dim_y: max_dim_y,
       description: description,
       label: label,
       unit: unit,
       standard_unit: standard_unit,
       display_unit: display_unit,
       format: format,
       min_value: min_value,
       max_value: max_value,
       writable_attr_name: writable_attr_name,
       level: level,
       root_attr_name: root_attr_name,
       enum_labels: enum_labels,
       att_alarm: att_alarm,
       event_prop: event_prop,
       extensions: extensions,
       sys_extensions: sys_extensions
     }, o}
  end

  @doc "Decode a Tango AttributeConfig_2 struct body."
  def dec_attribute_config_2(bin, off, order \\ :little) do
    {name, o} = dec_string(bin, off, order)
    {writable, o} = dec_attr_write_type(bin, o, order)
    {data_format, o} = dec_attr_data_format(bin, o, order)
    {data_type, o} = dec_long(bin, o, order)
    {max_dim_x, o} = dec_long(bin, o, order)
    {max_dim_y, o} = dec_long(bin, o, order)
    {description, o} = dec_string(bin, o, order)
    {label, o} = dec_string(bin, o, order)
    {unit, o} = dec_string(bin, o, order)
    {standard_unit, o} = dec_string(bin, o, order)
    {display_unit, o} = dec_string(bin, o, order)
    {format, o} = dec_string(bin, o, order)
    {min_value, o} = dec_string(bin, o, order)
    {max_value, o} = dec_string(bin, o, order)
    {min_alarm, o} = dec_string(bin, o, order)
    {max_alarm, o} = dec_string(bin, o, order)
    {writable_attr_name, o} = dec_string(bin, o, order)
    {level, o} = dec_disp_level(bin, o, order)
    {extensions, o} = dec_string_seq(bin, o, order)

    {%{
       type: :attribute_config_2,
       name: name,
       writable: writable,
       data_format: data_format,
       data_type: cmd_arg_type(data_type),
       max_dim_x: max_dim_x,
       max_dim_y: max_dim_y,
       description: description,
       label: label,
       unit: unit,
       standard_unit: standard_unit,
       display_unit: display_unit,
       format: format,
       min_value: min_value,
       max_value: max_value,
       min_alarm: min_alarm,
       max_alarm: max_alarm,
       writable_attr_name: writable_attr_name,
       level: level,
       extensions: extensions
     }, o}
  end

  @doc "Decode a minimal CORBA Any; returns `{{typecode, value}, new_offset}`."
  def dec_any(bin, off, order \\ :little) do
    {tc, o} = dec_typecode(bin, off, order)
    {value, o} = dec_value(tc, bin, o, order)
    {{tc, value}, o}
  end

  @doc """
  Decode a CORBA Any into the SAME `{tag, value}` shape `enc_any/2` consumes.

  Unlike `dec_any/3` (which returns the raw decoded TypeCode term plus a value in
  ad-hoc per-type shapes), this is the exact inverse of `enc_any/2`:
  `enc_any(acc, v) |> dec_any_tagged(0)` returns `{v, _off}` for every `v` the
  encoder accepts. That symmetry is what lets the IR-driven codec
  (`Tango.CDR.Interp`) round-trip `any`-typed fields. `void` decodes to the bare
  `:dev_void` atom.
  """
  def dec_any_tagged(bin, off, order \\ :little) do
    {tc, o} = dec_typecode(bin, off, order)
    any_tagged(tc, bin, o, order)
  end

  defp any_tagged(:null, _bin, off, _order), do: {:dev_void, off}

  defp any_tagged({:alias, repo_id, _name, _tc}, bin, off, order) do
    {tag, decoder} = alias_any_decoder(repo_id)
    {value, o} = decoder.(bin, off, order)
    {{tag, value}, o}
  end

  defp any_tagged({:enum, "IDL:Tango/DevState:1.0", _name, _labels}, bin, off, order) do
    {code, o} = dec_ulong(bin, off, order)
    {{:dev_state, code}, o}
  end

  defp any_tagged({:struct, "IDL:Tango/DevEncoded:1.0", _name, _members}, bin, off, order) do
    {value, o} = dec_dev_encoded(bin, off, order)
    {{:dev_encoded, value}, o}
  end

  defp any_tagged(
         {:struct, "IDL:Tango/DevVarLongStringArray:1.0", _name, _members},
         bin,
         off,
         order
       ) do
    {lvalue, o} = dec_long_seq(bin, off, order)
    {svalue, o} = dec_string_seq(bin, o, order)
    {{:dev_var_long_string_array, %{lvalue: lvalue, svalue: svalue}}, o}
  end

  defp any_tagged(
         {:struct, "IDL:Tango/DevVarDoubleStringArray:1.0", _name, _members},
         bin,
         off,
         order
       ) do
    {dvalue, o} = dec_double_seq(bin, off, order)
    {svalue, o} = dec_string_seq(bin, o, order)
    {{:dev_var_double_string_array, %{dvalue: dvalue, svalue: svalue}}, o}
  end

  defp any_tagged(tc, _bin, off, _order), do: {{:unsupported_any, tc}, off}

  # repo_id -> {tag, (bin, off, order) -> {value, off}} for the alias-typed Anys.
  # The tag and value shape match `enc_any/2` exactly so the pair round-trips.
  defp alias_any_decoder("IDL:Tango/DevBoolean:1.0"),
    do: {:dev_boolean, fn b, o, _ -> dec_boolean(b, o) end}

  defp alias_any_decoder("IDL:Tango/DevShort:1.0"), do: {:dev_short, &dec_short/3}
  defp alias_any_decoder("IDL:Tango/DevLong:1.0"), do: {:dev_long, &dec_long/3}
  defp alias_any_decoder("IDL:Tango/DevFloat:1.0"), do: {:dev_float, &dec_float/3}
  defp alias_any_decoder("IDL:Tango/DevDouble:1.0"), do: {:dev_double, &dec_double/3}
  defp alias_any_decoder("IDL:Tango/DevString:1.0"), do: {:dev_string, &dec_string/3}
  defp alias_any_decoder("IDL:Tango/DevUShort:1.0"), do: {:dev_ushort, &dec_ushort/3}
  defp alias_any_decoder("IDL:Tango/DevULong:1.0"), do: {:dev_ulong, &dec_ulong/3}
  defp alias_any_decoder("IDL:Tango/DevUChar:1.0"), do: {:dev_uchar, fn b, o, _ -> dec_octet(b, o) end}
  defp alias_any_decoder("IDL:Tango/DevLong64:1.0"), do: {:dev_long64, &dec_longlong/3}
  defp alias_any_decoder("IDL:Tango/DevULong64:1.0"), do: {:dev_ulong64, &dec_ulonglong/3}

  defp alias_any_decoder("IDL:Tango/DevVarStringArray:1.0"),
    do: {:dev_var_string_array, &dec_string_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarShortArray:1.0"),
    do: {:dev_var_short_array, &dec_short_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarLongArray:1.0"),
    do: {:dev_var_long_array, &dec_long_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarUShortArray:1.0"),
    do: {:dev_var_ushort_array, &dec_ushort_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarULongArray:1.0"),
    do: {:dev_var_ulong_array, &dec_ulong_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarLong64Array:1.0"),
    do: {:dev_var_long64_array, &dec_longlong_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarULong64Array:1.0"),
    do: {:dev_var_ulong64_array, &dec_ulonglong_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarFloatArray:1.0"),
    do: {:dev_var_float_array, &dec_float_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarBooleanArray:1.0"),
    do: {:dev_var_boolean_array, &dec_boolean_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarDoubleArray:1.0"),
    do: {:dev_var_double_array, &dec_double_seq/3}

  defp alias_any_decoder("IDL:Tango/DevVarCharArray:1.0"),
    do: {:dev_var_char_array, &dec_octet_seq/3}

  @doc "Decode a CORBA user exception body."
  def dec_user_exception(bin, off, order \\ :little) do
    {repo_id, o} = dec_string(bin, off, order)

    case repo_id do
      "IDL:Tango/DevFailed:1.0" ->
        {errors, o} = dec_dev_error_seq(bin, o, order)
        {Tango.DevFailed.new(errors), o}

      "IDL:Tango/MultiDevFailed:1.0" ->
        {errors, o} = dec_named_dev_error_seq(bin, o, order)
        {Tango.MultiDevFailed.new(errors), o}

      other ->
        {%{type: :unknown_user_exception, repo_id: other}, o}
    end
  end

  # ---- CORBA TypeCode subset -------------------------------------------
  # TCKind values from CORBA: tk_null=0, tk_short=2, tk_long=3, tk_float=6,
  # tk_double=7, tk_boolean=8, tk_octet=10, tk_struct=15, tk_string=18,
  # tk_sequence=19, tk_alias=21. Complex TypeCode parameters are CDR
  # encapsulations: ulong byte_count + octet byte_order + CDR params.
  defp enc_typecode(acc, :null), do: enc_ulong(acc, 0)
  defp enc_typecode(acc, :short), do: enc_ulong(acc, 2)
  defp enc_typecode(acc, :long), do: enc_ulong(acc, 3)
  defp enc_typecode(acc, :ushort), do: enc_ulong(acc, 4)
  defp enc_typecode(acc, :ulong), do: enc_ulong(acc, 5)
  defp enc_typecode(acc, :float), do: enc_ulong(acc, 6)
  defp enc_typecode(acc, :double), do: enc_ulong(acc, 7)
  defp enc_typecode(acc, :boolean), do: enc_ulong(acc, 8)
  defp enc_typecode(acc, :octet), do: enc_ulong(acc, 10)
  defp enc_typecode(acc, :longlong), do: enc_ulong(acc, 23)
  defp enc_typecode(acc, :ulonglong), do: enc_ulong(acc, 24)

  defp enc_typecode(acc, {:string, max_length}) do
    acc
    |> enc_ulong(18)
    |> enc_ulong(max_length)
  end

  defp enc_typecode(acc, {:sequence, elem_tc, max_length}) do
    params =
      <<1>>
      |> enc_typecode(elem_tc)
      |> enc_ulong(max_length)

    acc
    |> enc_ulong(19)
    |> enc_octet_seq(params)
  end

  defp enc_typecode(acc, {:struct, repo_id, name, members}) do
    params =
      <<1>>
      |> enc_string(repo_id)
      |> enc_string(name)
      |> enc_seq(members, fn a, {member_name, member_tc} ->
        a
        |> enc_string(member_name)
        |> enc_typecode(member_tc)
      end)

    acc
    |> enc_ulong(15)
    |> enc_octet_seq(params)
  end

  defp enc_typecode(acc, {:alias, repo_id, name, aliased_tc}) do
    params =
      <<1>>
      |> enc_string(repo_id)
      |> enc_string(name)
      |> enc_typecode(aliased_tc)

    acc
    |> enc_ulong(21)
    |> enc_octet_seq(params)
  end

  # tk_enum (TCKind 17): repo_id, name, ordered member labels. The Any value is
  # the enum ordinal as an unsigned long.
  defp enc_typecode(acc, {:enum, repo_id, name, members}) do
    params =
      <<1>>
      |> enc_string(repo_id)
      |> enc_string(name)
      |> enc_seq(members, &enc_string/2)

    acc
    |> enc_ulong(17)
    |> enc_octet_seq(params)
  end

  defp dev_state_tc do
    labels = Enum.map(Tango.DevState.states(), &Atom.to_string/1)
    {:enum, "IDL:Tango/DevState:1.0", "DevState", labels}
  end

  defp tango_alias_tc(:dev_boolean),
    do: {:alias, "IDL:Tango/DevBoolean:1.0", "DevBoolean", :boolean}

  defp tango_alias_tc(:dev_short), do: {:alias, "IDL:Tango/DevShort:1.0", "DevShort", :short}
  defp tango_alias_tc(:dev_long), do: {:alias, "IDL:Tango/DevLong:1.0", "DevLong", :long}
  defp tango_alias_tc(:dev_float), do: {:alias, "IDL:Tango/DevFloat:1.0", "DevFloat", :float}
  defp tango_alias_tc(:dev_double), do: {:alias, "IDL:Tango/DevDouble:1.0", "DevDouble", :double}
  defp tango_alias_tc(:dev_ushort), do: {:alias, "IDL:Tango/DevUShort:1.0", "DevUShort", :ushort}
  defp tango_alias_tc(:dev_ulong), do: {:alias, "IDL:Tango/DevULong:1.0", "DevULong", :ulong}
  defp tango_alias_tc(:dev_uchar), do: {:alias, "IDL:Tango/DevUChar:1.0", "DevUChar", :octet}

  defp tango_alias_tc(:dev_long64),
    do: {:alias, "IDL:Tango/DevLong64:1.0", "DevLong64", :longlong}

  defp tango_alias_tc(:dev_ulong64),
    do: {:alias, "IDL:Tango/DevULong64:1.0", "DevULong64", :ulonglong}

  defp tango_alias_tc(:dev_string),
    do: {:alias, "IDL:Tango/DevString:1.0", "DevString", {:string, 0}}

  defp tango_alias_tc(:dev_var_string_array),
    do:
      {:alias, "IDL:Tango/DevVarStringArray:1.0", "DevVarStringArray",
       {:sequence, {:string, 0}, 0}}

  defp tango_alias_tc(:dev_var_short_array),
    do: {:alias, "IDL:Tango/DevVarShortArray:1.0", "DevVarShortArray", {:sequence, :short, 0}}

  defp tango_alias_tc(:dev_var_long_array),
    do: {:alias, "IDL:Tango/DevVarLongArray:1.0", "DevVarLongArray", {:sequence, :long, 0}}

  defp tango_alias_tc(:dev_var_ushort_array),
    do: {:alias, "IDL:Tango/DevVarUShortArray:1.0", "DevVarUShortArray", {:sequence, :ushort, 0}}

  defp tango_alias_tc(:dev_var_ulong_array),
    do: {:alias, "IDL:Tango/DevVarULongArray:1.0", "DevVarULongArray", {:sequence, :ulong, 0}}

  defp tango_alias_tc(:dev_var_long64_array),
    do:
      {:alias, "IDL:Tango/DevVarLong64Array:1.0", "DevVarLong64Array", {:sequence, :longlong, 0}}

  defp tango_alias_tc(:dev_var_ulong64_array),
    do:
      {:alias, "IDL:Tango/DevVarULong64Array:1.0", "DevVarULong64Array",
       {:sequence, :ulonglong, 0}}

  defp tango_alias_tc(:dev_var_float_array),
    do: {:alias, "IDL:Tango/DevVarFloatArray:1.0", "DevVarFloatArray", {:sequence, :float, 0}}

  defp tango_alias_tc(:dev_var_double_array),
    do: {:alias, "IDL:Tango/DevVarDoubleArray:1.0", "DevVarDoubleArray", {:sequence, :double, 0}}

  defp tango_alias_tc(:dev_var_boolean_array),
    do:
      {:alias, "IDL:Tango/DevVarBooleanArray:1.0", "DevVarBooleanArray", {:sequence, :boolean, 0}}

  defp tango_alias_tc(:dev_var_char_array),
    do: {:alias, "IDL:Tango/DevVarCharArray:1.0", "DevVarCharArray", {:sequence, :octet, 0}}

  defp enc_err_severity(acc, :WARN), do: enc_ulong(acc, 0)
  defp enc_err_severity(acc, :ERR), do: enc_ulong(acc, 1)
  defp enc_err_severity(acc, :PANIC), do: enc_ulong(acc, 2)
  defp enc_err_severity(acc, n) when is_integer(n), do: enc_ulong(acc, n)

  defp enc_attr_quality(acc, :ATTR_VALID), do: enc_ulong(acc, 0)
  defp enc_attr_quality(acc, :ATTR_INVALID), do: enc_ulong(acc, 1)
  defp enc_attr_quality(acc, :ATTR_ALARM), do: enc_ulong(acc, 2)
  defp enc_attr_quality(acc, :ATTR_CHANGING), do: enc_ulong(acc, 3)
  defp enc_attr_quality(acc, :ATTR_WARNING), do: enc_ulong(acc, 4)
  defp enc_attr_quality(acc, n) when is_integer(n), do: enc_ulong(acc, n)

  defp enc_attr_data_format(acc, :SCALAR), do: enc_ulong(acc, 0)
  defp enc_attr_data_format(acc, :SPECTRUM), do: enc_ulong(acc, 1)
  defp enc_attr_data_format(acc, :IMAGE), do: enc_ulong(acc, 2)
  defp enc_attr_data_format(acc, :FMT_UNKNOWN), do: enc_ulong(acc, 3)
  defp enc_attr_data_format(acc, n) when is_integer(n), do: enc_ulong(acc, n)

  defp enc_disp_level(acc, :OPERATOR), do: enc_ulong(acc, 0)
  defp enc_disp_level(acc, :EXPERT), do: enc_ulong(acc, 1)
  defp enc_disp_level(acc, :DL_UNKNOWN), do: enc_ulong(acc, 2)
  defp enc_disp_level(acc, n) when is_integer(n), do: enc_ulong(acc, n)

  defp enc_time_val(acc, %{tv_sec: sec, tv_usec: usec, tv_nsec: nsec}) do
    acc
    |> enc_long(sec)
    |> enc_long(usec)
    |> enc_long(nsec)
  end

  defp enc_attribute_dim(acc, %{dim_x: x, dim_y: y}) do
    acc
    |> enc_long(x)
    |> enc_long(y)
  end

  defp dec_err_severity(bin, off, order) do
    {value, o} = dec_ulong(bin, off, order)

    severity =
      case value do
        0 -> :WARN
        1 -> :ERR
        2 -> :PANIC
        n -> {:unknown_err_severity, n}
      end

    {severity, o}
  end

  defp dec_attr_quality(bin, off, order) do
    {value, o} = dec_ulong(bin, off, order)

    quality =
      case value do
        0 -> :ATTR_VALID
        1 -> :ATTR_INVALID
        2 -> :ATTR_ALARM
        3 -> :ATTR_CHANGING
        4 -> :ATTR_WARNING
        n -> {:unknown_attr_quality, n}
      end

    {quality, o}
  end

  defp dec_attr_data_format(bin, off, order) do
    {value, o} = dec_ulong(bin, off, order)

    format =
      case value do
        0 -> :SCALAR
        1 -> :SPECTRUM
        2 -> :IMAGE
        3 -> :FMT_UNKNOWN
        n -> {:unknown_attr_data_format, n}
      end

    {format, o}
  end

  defp dec_attribute_data_type(bin, off, order) do
    {value, o} = dec_ulong(bin, off, order)
    {attribute_data_type(value), o}
  end

  defp attribute_data_type(0), do: :ATT_BOOL
  defp attribute_data_type(1), do: :ATT_SHORT
  defp attribute_data_type(2), do: :ATT_LONG
  defp attribute_data_type(3), do: :ATT_LONG64
  defp attribute_data_type(4), do: :ATT_FLOAT
  defp attribute_data_type(5), do: :ATT_DOUBLE
  defp attribute_data_type(6), do: :ATT_UCHAR
  defp attribute_data_type(7), do: :ATT_USHORT
  defp attribute_data_type(8), do: :ATT_ULONG
  defp attribute_data_type(9), do: :ATT_ULONG64
  defp attribute_data_type(10), do: :ATT_STRING
  defp attribute_data_type(11), do: :ATT_STATE
  defp attribute_data_type(12), do: :DEVICE_STATE
  defp attribute_data_type(13), do: :ATT_ENCODED
  defp attribute_data_type(14), do: :ATT_NO_DATA
  defp attribute_data_type(n), do: {:unknown_attribute_data_type, n}

  # Tango CmdArgType (tango_const.h) -> atom. Used for the `data_type` field of
  # AttributeValue_5/AttributeConfig_5 (the Tango type, not the union tag).
  defp cmd_arg_type(0), do: :dev_void
  defp cmd_arg_type(1), do: :dev_boolean
  defp cmd_arg_type(2), do: :dev_short
  defp cmd_arg_type(3), do: :dev_long
  defp cmd_arg_type(4), do: :dev_float
  defp cmd_arg_type(5), do: :dev_double
  defp cmd_arg_type(6), do: :dev_ushort
  defp cmd_arg_type(7), do: :dev_ulong
  defp cmd_arg_type(8), do: :dev_string
  defp cmd_arg_type(19), do: :dev_state
  defp cmd_arg_type(22), do: :dev_uchar
  defp cmd_arg_type(23), do: :dev_long64
  defp cmd_arg_type(24), do: :dev_ulong64
  defp cmd_arg_type(28), do: :dev_encoded
  defp cmd_arg_type(29), do: :dev_enum
  defp cmd_arg_type(n), do: {:unknown_cmd_arg_type, n}

  @doc """
  Tango type atom -> CmdArgType integer (the inverse of the decode mapping).

  This is the single place the canonical data-type *meaning* (`:dev_long`) is
  projected onto its Tango wire code (3). Shared by every attribute config/value
  encoder so the meaning→wire mapping is defined once.
  """
  @spec cmd_arg_code(atom()) :: non_neg_integer()
  def cmd_arg_code(:dev_void), do: 0
  def cmd_arg_code(:dev_boolean), do: 1
  def cmd_arg_code(:dev_short), do: 2
  def cmd_arg_code(:dev_long), do: 3
  def cmd_arg_code(:dev_float), do: 4
  def cmd_arg_code(:dev_double), do: 5
  def cmd_arg_code(:dev_ushort), do: 6
  def cmd_arg_code(:dev_ulong), do: 7
  def cmd_arg_code(:dev_string), do: 8
  def cmd_arg_code(:dev_var_long_array), do: 11
  def cmd_arg_code(:dev_state), do: 19
  def cmd_arg_code(:dev_uchar), do: 22
  def cmd_arg_code(:dev_long64), do: 23
  def cmd_arg_code(:dev_ulong64), do: 24
  def cmd_arg_code(:dev_encoded), do: 28
  def cmd_arg_code(:dev_enum), do: 29

  defp dec_time_val(bin, off, order) do
    {sec, o} = dec_long(bin, off, order)
    {usec, o} = dec_long(bin, o, order)
    {nsec, o} = dec_long(bin, o, order)
    {%{tv_sec: sec, tv_usec: usec, tv_nsec: nsec}, o}
  end

  defp dec_attribute_dim(bin, off, order) do
    {x, o} = dec_long(bin, off, order)
    {y, o} = dec_long(bin, o, order)
    {%{dim_x: x, dim_y: y}, o}
  end

  defp dec_dev_cmd_info(bin, off, order) do
    {cmd_name, o} = dec_string(bin, off, order)
    {cmd_tag, o} = dec_long(bin, o, order)
    {in_type, o} = dec_long(bin, o, order)
    {out_type, o} = dec_long(bin, o, order)
    {in_type_desc, o} = dec_string(bin, o, order)
    {out_type_desc, o} = dec_string(bin, o, order)

    {%{
       cmd_name: cmd_name,
       cmd_tag: cmd_tag,
       in_type: in_type,
       out_type: out_type,
       in_type_desc: in_type_desc,
       out_type_desc: out_type_desc
     }, o}
  end

  @doc "Decode a Tango DevCmdInfo_2 struct body."
  def dec_dev_cmd_info_2(bin, off, order \\ :little) do
    {cmd_name, o} = dec_string(bin, off, order)
    {level, o} = dec_disp_level(bin, o, order)
    {cmd_tag, o} = dec_long(bin, o, order)
    {in_type, o} = dec_long(bin, o, order)
    {out_type, o} = dec_long(bin, o, order)
    {in_type_desc, o} = dec_string(bin, o, order)
    {out_type_desc, o} = dec_string(bin, o, order)

    {%{
       cmd_name: cmd_name,
       level: level,
       cmd_tag: cmd_tag,
       in_type: in_type,
       out_type: out_type,
       in_type_desc: in_type_desc,
       out_type_desc: out_type_desc
     }, o}
  end

  defp dec_disp_level(bin, off, order) do
    {value, o} = dec_ulong(bin, off, order)

    level =
      case value do
        0 -> :OPERATOR
        1 -> :EXPERT
        2 -> :DL_UNKNOWN
        n -> {:unknown_disp_level, n}
      end

    {level, o}
  end

  defp dec_attr_write_type(bin, off, order) do
    {value, o} = dec_ulong(bin, off, order)

    writable =
      case value do
        0 -> :READ
        1 -> :READ_WITH_WRITE
        2 -> :WRITE
        3 -> :READ_WRITE
        4 -> :WT_UNKNOWN
        n -> {:unknown_attr_write_type, n}
      end

    {writable, o}
  end

  defp dec_attribute_alarm(bin, off, order) do
    {min_alarm, o} = dec_string(bin, off, order)
    {max_alarm, o} = dec_string(bin, o, order)
    {min_warning, o} = dec_string(bin, o, order)
    {max_warning, o} = dec_string(bin, o, order)
    {delta_t, o} = dec_string(bin, o, order)
    {delta_val, o} = dec_string(bin, o, order)
    {extensions, o} = dec_string_seq(bin, o, order)

    {%{
       min_alarm: min_alarm,
       max_alarm: max_alarm,
       min_warning: min_warning,
       max_warning: max_warning,
       delta_t: delta_t,
       delta_val: delta_val,
       extensions: extensions
     }, o}
  end

  defp dec_event_properties(bin, off, order) do
    {rel_change, o} = dec_string(bin, off, order)
    {abs_change, o} = dec_string(bin, o, order)
    {ch_extensions, o} = dec_string_seq(bin, o, order)
    {period, o} = dec_string(bin, o, order)
    {per_extensions, o} = dec_string_seq(bin, o, order)
    {arch_rel_change, o} = dec_string(bin, o, order)
    {arch_abs_change, o} = dec_string(bin, o, order)
    {arch_period, o} = dec_string(bin, o, order)
    {arch_extensions, o} = dec_string_seq(bin, o, order)

    {%{
       ch_event: %{
         rel_change: rel_change,
         abs_change: abs_change,
         extensions: ch_extensions
       },
       per_event: %{period: period, extensions: per_extensions},
       arch_event: %{
         rel_change: arch_rel_change,
         abs_change: arch_abs_change,
         period: arch_period,
         extensions: arch_extensions
       }
     }, o}
  end

  defp dec_attr_union_value(bin, off, order, data_type, fun) do
    {value, o} = fun.(bin, off, order)
    {%{type: data_type, value: value}, o}
  end

  defp dec_boolean_value(bin, off, _order), do: dec_boolean(bin, off)

  defp dec_dev_state_value(bin, off, order) do
    {value, o} = dec_long(bin, off, order)
    {dev_state(value), o}
  end

  defp dec_dev_state_seq(bin, off, order) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_dev_state_value(bin, acc_off, order) end)
  end

  defp dec_dev_encoded_seq(bin, off, order) do
    {len, o} = dec_ulong(bin, off, order)
    Enum.map_reduce(1..len//1, o, fn _, acc_off -> dec_dev_encoded(bin, acc_off, order) end)
  end

  defp dec_dev_encoded(bin, off, order) do
    {format, o} = dec_string(bin, off, order)
    {data, o} = dec_octet_seq(bin, o, order)
    {%{encoded_format: format, encoded_data: data}, o}
  end

  defp dev_state(0), do: :ON
  defp dev_state(1), do: :OFF
  defp dev_state(2), do: :CLOSE
  defp dev_state(3), do: :OPEN
  defp dev_state(4), do: :INSERT
  defp dev_state(5), do: :EXTRACT
  defp dev_state(6), do: :MOVING
  defp dev_state(7), do: :STANDBY
  defp dev_state(8), do: :FAULT
  defp dev_state(9), do: :INIT
  defp dev_state(10), do: :RUNNING
  defp dev_state(11), do: :ALARM
  defp dev_state(12), do: :DISABLE
  defp dev_state(13), do: :UNKNOWN
  defp dev_state(n), do: {:unknown_dev_state, n}

  defp dev_encoded_tc do
    {:struct, "IDL:Tango/DevEncoded:1.0", "DevEncoded",
     [
       {"encoded_format", tango_alias_tc(:dev_string)},
       {"encoded_data", tango_alias_tc(:dev_var_char_array)}
     ]}
  end

  defp dev_var_long_string_array_tc do
    {:struct, "IDL:Tango/DevVarLongStringArray:1.0", "DevVarLongStringArray",
     [
       {"lvalue", {:sequence, :long, 0}},
       {"svalue", {:sequence, {:string, 0}, 0}}
     ]}
  end

  defp dev_var_double_string_array_tc do
    {:struct, "IDL:Tango/DevVarDoubleStringArray:1.0", "DevVarDoubleStringArray",
     [
       {"dvalue", {:sequence, :double, 0}},
       {"svalue", {:sequence, {:string, 0}, 0}}
     ]}
  end

  defp dec_typecode(bin, off, order) do
    case dec_ulong(bin, off, order) do
      {0, o} ->
        {:null, o}

      {2, o} ->
        {:short, o}

      {3, o} ->
        {:long, o}

      {4, o} ->
        {:ushort, o}

      {5, o} ->
        {:ulong, o}

      {6, o} ->
        {:float, o}

      {7, o} ->
        {:double, o}

      {8, o} ->
        {:boolean, o}

      {10, o} ->
        {:octet, o}

      {23, o} ->
        {:longlong, o}

      {24, o} ->
        {:ulonglong, o}

      {18, o} ->
        {max, o} = dec_ulong(bin, o, order)
        {{:string, max}, o}

      {15, o} ->
        {params, o} = dec_typecode_params(bin, o, order)
        {porder, po} = encapsulation_order(params)
        {repo_id, po} = dec_string(params, po, porder)
        {name, po} = dec_string(params, po, porder)
        {members, _po} = dec_typecode_members(params, po, porder)
        {{:struct, repo_id, name, members}, o}

      {19, o} ->
        {params, o} = dec_typecode_params(bin, o, order)
        {porder, po} = encapsulation_order(params)
        {elem_tc, po} = dec_typecode(params, po, porder)
        {max, _po} = dec_ulong(params, po, porder)
        {{:sequence, elem_tc, max}, o}

      {21, o} ->
        {params, o} = dec_typecode_params(bin, o, order)
        {porder, po} = encapsulation_order(params)
        {repo_id, po} = dec_string(params, po, porder)
        {name, po} = dec_string(params, po, porder)
        {aliased_tc, _po} = dec_typecode(params, po, porder)
        {{:alias, repo_id, name, aliased_tc}, o}

      {17, o} ->
        {params, o} = dec_typecode_params(bin, o, order)
        {porder, po} = encapsulation_order(params)
        {repo_id, po} = dec_string(params, po, porder)
        {name, po} = dec_string(params, po, porder)
        {labels, _po} = dec_string_seq(params, po, porder)
        {{:enum, repo_id, name, labels}, o}

      {kind, o} ->
        {{:unsupported_typecode, kind}, o}
    end
  end

  defp dec_typecode_params(bin, off, order) do
    {len, o} = dec_ulong(bin, off, order)
    {binary_part(bin, o, len), o + len}
  end

  defp encapsulation_order(<<flag, _::binary>>) do
    {if(flag == 1, do: :little, else: :big), 1}
  end

  defp dec_typecode_members(bin, off, order) do
    {len, o} = dec_ulong(bin, off, order)

    Enum.map_reduce(1..len//1, o, fn _, acc_off ->
      {name, o} = dec_string(bin, acc_off, order)
      {tc, o} = dec_typecode(bin, o, order)
      {{name, tc}, o}
    end)
  end

  defp dec_value({:alias, "IDL:Tango/DevBoolean:1.0", "DevBoolean", _tc}, bin, off, _order),
    do: dec_boolean(bin, off)

  defp dec_value({:alias, "IDL:Tango/DevShort:1.0", "DevShort", _tc}, bin, off, order),
    do: dec_short(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevLong:1.0", "DevLong", _tc}, bin, off, order),
    do: dec_long(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevFloat:1.0", "DevFloat", _tc}, bin, off, order),
    do: dec_float(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevDouble:1.0", "DevDouble", _tc}, bin, off, order),
    do: dec_double(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevUShort:1.0", "DevUShort", _tc}, bin, off, order),
    do: dec_ushort(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevULong:1.0", "DevULong", _tc}, bin, off, order),
    do: dec_ulong(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevUChar:1.0", "DevUChar", _tc}, bin, off, _order),
    do: dec_octet(bin, off)

  defp dec_value({:alias, "IDL:Tango/DevLong64:1.0", "DevLong64", _tc}, bin, off, order),
    do: dec_longlong(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevULong64:1.0", "DevULong64", _tc}, bin, off, order),
    do: dec_ulonglong(bin, off, order)

  defp dec_value({:alias, "IDL:Tango/DevString:1.0", "DevString", _tc}, bin, off, order),
    do: dec_string(bin, off, order)

  defp dec_value(
         {:alias, "IDL:Tango/DevVarStringArray:1.0", "DevVarStringArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_string_seq(bin, off, order)
    {%{type: :dev_var_string_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarShortArray:1.0", "DevVarShortArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_short_seq(bin, off, order)
    {%{type: :dev_var_short_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarLongArray:1.0", "DevVarLongArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_long_seq(bin, off, order)
    {%{type: :dev_var_long_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarUShortArray:1.0", "DevVarUShortArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_ushort_seq(bin, off, order)
    {%{type: :dev_var_ushort_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarULongArray:1.0", "DevVarULongArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_ulong_seq(bin, off, order)
    {%{type: :dev_var_ulong_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarLong64Array:1.0", "DevVarLong64Array", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_longlong_seq(bin, off, order)
    {%{type: :dev_var_long64_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarULong64Array:1.0", "DevVarULong64Array", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_ulonglong_seq(bin, off, order)
    {%{type: :dev_var_ulong64_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarFloatArray:1.0", "DevVarFloatArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_float_seq(bin, off, order)
    {%{type: :dev_var_float_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarBooleanArray:1.0", "DevVarBooleanArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_boolean_seq(bin, off, order)
    {%{type: :dev_var_boolean_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarDoubleArray:1.0", "DevVarDoubleArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_double_seq(bin, off, order)
    {%{type: :dev_var_double_array, value: value}, o}
  end

  defp dec_value(
         {:alias, "IDL:Tango/DevVarCharArray:1.0", "DevVarCharArray", _tc},
         bin,
         off,
         order
       ) do
    {value, o} = dec_octet_seq(bin, off, order)
    {%{type: :dev_var_char_array, value: value}, o}
  end

  defp dec_value({:enum, "IDL:Tango/DevState:1.0", "DevState", _labels}, bin, off, order) do
    {code, o} = dec_ulong(bin, off, order)
    {%{type: :dev_state, value: Tango.DevState.atom(code)}, o}
  end

  defp dec_value({:enum, _repo_id, _name, _labels}, bin, off, order),
    do: dec_ulong(bin, off, order)

  defp dec_value({:alias, _repo_id, _name, tc}, bin, off, order),
    do: dec_value(tc, bin, off, order)

  defp dec_value(:null, _bin, off, _order), do: {nil, off}
  defp dec_value(:boolean, bin, off, _order), do: dec_boolean(bin, off)
  defp dec_value(:short, bin, off, order), do: dec_short(bin, off, order)
  defp dec_value(:ushort, bin, off, order), do: dec_ushort(bin, off, order)
  defp dec_value({:string, _max}, bin, off, order), do: dec_string(bin, off, order)
  defp dec_value(:long, bin, off, order), do: dec_long(bin, off, order)
  defp dec_value(:ulong, bin, off, order), do: dec_ulong(bin, off, order)
  defp dec_value(:longlong, bin, off, order), do: dec_longlong(bin, off, order)
  defp dec_value(:ulonglong, bin, off, order), do: dec_ulonglong(bin, off, order)
  defp dec_value(:float, bin, off, order), do: dec_float(bin, off, order)
  defp dec_value(:double, bin, off, order), do: dec_double(bin, off, order)
  defp dec_value(:octet, bin, off, _order), do: dec_octet(bin, off)
  defp dec_value({:sequence, :short, _max}, bin, off, order), do: dec_short_seq(bin, off, order)
  defp dec_value({:sequence, :ushort, _max}, bin, off, order), do: dec_ushort_seq(bin, off, order)
  defp dec_value({:sequence, :long, _max}, bin, off, order), do: dec_long_seq(bin, off, order)
  defp dec_value({:sequence, :ulong, _max}, bin, off, order), do: dec_ulong_seq(bin, off, order)

  defp dec_value({:sequence, :longlong, _max}, bin, off, order),
    do: dec_longlong_seq(bin, off, order)

  defp dec_value({:sequence, :ulonglong, _max}, bin, off, order),
    do: dec_ulonglong_seq(bin, off, order)

  defp dec_value({:sequence, :float, _max}, bin, off, order), do: dec_float_seq(bin, off, order)
  defp dec_value({:sequence, :double, _max}, bin, off, order), do: dec_double_seq(bin, off, order)
  defp dec_value({:sequence, :octet, _max}, bin, off, order), do: dec_octet_seq(bin, off, order)

  defp dec_value({:sequence, :boolean, _max}, bin, off, order),
    do: dec_boolean_seq(bin, off, order)

  defp dec_value({:sequence, {:string, _max}, _seq_max}, bin, off, order) do
    dec_string_seq(bin, off, order)
  end

  defp dec_value(
         {:struct, "IDL:Tango/DevVarLongStringArray:1.0", "DevVarLongStringArray", _members},
         bin,
         off,
         order
       ) do
    {lvalue, o} = dec_long_seq(bin, off, order)
    {svalue, o} = dec_string_seq(bin, o, order)
    {%{type: :dev_var_long_string_array, lvalue: lvalue, svalue: svalue}, o}
  end

  defp dec_value(
         {:struct, "IDL:Tango/DevVarDoubleStringArray:1.0", "DevVarDoubleStringArray", _members},
         bin,
         off,
         order
       ) do
    {dvalue, o} = dec_double_seq(bin, off, order)
    {svalue, o} = dec_string_seq(bin, o, order)
    {%{type: :dev_var_double_string_array, dvalue: dvalue, svalue: svalue}, o}
  end

  defp dec_value({:struct, "IDL:Tango/DevEncoded:1.0", "DevEncoded", _members}, bin, off, order) do
    {format, o} = dec_string(bin, off, order)
    {data, o} = dec_octet_seq(bin, o, order)
    {%{type: :dev_encoded, encoded_format: format, encoded_data: data}, o}
  end

  defp dec_value(tc, _bin, off, _order), do: {{:unsupported_value_type, tc}, off}
end
