defmodule TangoGleam.Server.Wire do
  @moduledoc false

  alias Tango.{CDR, Fault, GIOP, Op, Reply}
  alias Tango.Wire.GiopCdr
  alias TangoGleam.Scalar

  @max_frame 1_048_576
  @idle_timeout 10_000
  @command_ops ~w(command_inout command_inout_2 command_inout_4)
  @unknown_object "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0"
  @primitive_any %{
    dev_short: {2, &CDR.enc_short/2},
    dev_long: {3, &CDR.enc_long/2},
    dev_ushort: {4, &CDR.enc_ushort/2},
    dev_ulong: {5, &CDR.enc_ulong/2},
    dev_float: {6, &CDR.enc_float/2},
    dev_double: {7, &CDR.enc_double/2},
    dev_boolean: {8, &CDR.enc_boolean/2},
    dev_uchar: {10, &CDR.enc_octet/2},
    dev_long64: {23, &CDR.enc_longlong/2},
    dev_ulong64: {24, &CDR.enc_ulonglong/2}
  }

  def serve(socket, device, object_key) do
    with {:ok, header} <- :gen_tcp.recv(socket, 12, @idle_timeout),
         {:ok, %{version: {1, 0}, flags: flags, size: size} = frame} <- GIOP.parse_header(header),
         true <- flags in [0, 1] and size in 1..@max_frame,
         {:ok, body} <- :gen_tcp.recv(socket, size, @idle_timeout),
         :ok <- reply(socket, device, object_key, frame, body) do
      serve(socket, device, object_key)
    end
  end

  defp reply(socket, device, key, %{message_type: 0, order: order}, body) do
    req = GIOP.parse_request(body, order)

    result =
      if req.object_key == key do
        GenServer.call(device, {:dispatch, decode(req)}, :infinity)
      else
        Fault.system(@unknown_object)
      end

    case encode_reply(req, result) do
      :noreply -> :ok
      packet -> :gen_tcp.send(socket, packet)
    end
  end

  # LocateRequest/LocateReply are the GIOP 1.0 existence probe, not Tango RPCs.
  defp reply(socket, _, key, %{message_type: 3, order: order}, body) do
    {id, off} = CDR.dec_ulong(body, 0, order)
    {target, _} = CDR.dec_octet_seq(body, off, order)
    status = if key == target, do: 1, else: 0
    :gen_tcp.send(socket, <<"GIOP", 1, 0, 1, 4, 8::little-32, id::little-32, status::little-32>>)
  end

  defp reply(_, _, _, _, _), do: :close

  defp encode_reply(%{response_expected: true, operation: op, request_id: id}, %Reply{
         payload: value
       })
       when op in @command_ops do
    GIOP.encode_reply(id, :ok, &encode_any(&1, value))
  end

  defp encode_reply(req, result), do: GiopCdr.encode_reply(req, result)

  # PyTango extracts scalar replies by their outer TypeCode kind. cppTango
  # sends bare primitives for its scalar typedefs, not tk_alias wrappers.
  defp encode_any(acc, text) when is_binary(text), do: encode_any(acc, {:dev_string, text})

  defp encode_any(acc, {:dev_string, text}) do
    acc |> CDR.enc_ulong(18) |> CDR.enc_ulong(0) |> CDR.enc_string(text)
  end

  defp encode_any(acc, {tag, value} = typed) do
    case Map.fetch(@primitive_any, tag) do
      {:ok, {kind, encode}} -> acc |> CDR.enc_ulong(kind) |> encode.(value)
      :error -> CDR.enc_any(acc, typed)
    end
  end

  defp encode_any(acc, value), do: CDR.enc_any(acc, value)

  defp decode(%{operation: op, object_key: key, args: bytes, args_offset: offset, order: order}) do
    case op do
      "ping" ->
        %Op.Ping{target: key}

      "_get_name" ->
        %Op.GetName{target: key}

      "_get_state" ->
        %Op.GetState{target: key}

      "_get_status" ->
        %Op.GetStatus{target: key}

      "_get_adm_name" ->
        %Op.GetAdmName{target: key}

      "info" ->
        %Op.Info{target: key}

      "_non_existent" ->
        %Op.NonExistent{target: key}

      "command_list_query_2" ->
        %Op.CommandListQuery{target: key}

      "get_pipe_config_5" ->
        %Op.GetPipeConfig{target: key}

      "_is_a" ->
        {id, _} = CDR.dec_string(bytes, offset, order)
        %Op.IsA{target: key, repo_id: id}

      "command_query_2" ->
        {name, _} = CDR.dec_string(bytes, offset, order)
        %Op.CommandQuery{target: key, command: name}

      op when op in @command_ops ->
        {name, off} = CDR.dec_string(bytes, offset, order)
        {{tc, value}, _} = CDR.dec_any(bytes, off, order)
        %Op.CommandInout{target: key, command: name, argin: Scalar.from_any(tc, value)}

      "read_attributes_5" ->
        {names, _} = CDR.dec_string_seq(bytes, offset, order)
        %Op.ReadAttributes{target: key, names: names}

      "write_attributes_4" ->
        {values, _} = CDR.dec_attribute_value_4_seq(bytes, offset, order)
        %Op.WriteAttributes{target: key, values: values}

      op when op in ["get_attribute_config_5", "get_attribute_config_2"] ->
        {names, _} = CDR.dec_string_seq(bytes, offset, order)

        %Op.GetAttributeConfig{
          target: key,
          names: names,
          version: if(op == "get_attribute_config_5", do: 5, else: 2)
        }

      _ ->
        %Op.Unknown{target: key, operation: op}
    end
  end
end
