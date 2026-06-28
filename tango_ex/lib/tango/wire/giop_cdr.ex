defmodule Tango.Wire.GiopCdr do
  @moduledoc """
  The classic Tango wire adapter (phase 08, B1): GIOP framing + CDR marshalling,
  wrapping the validated `Tango.GIOP`/`Tango.CDR` codecs. Implements `Tango.Wire`.

  `read/1` frames one GIOP Request off the stream, parses it, and decodes its
  arguments into a `Tango.Op` (all CDR `dec_*` lives here). `encode_reply/2`
  marshals a `Tango.Reply`/`Tango.Fault` back into a GIOP Reply, picking the CDR
  encoder by the operation it is answering (all reply-side `enc_*` lives here).
  No operation logic — that is the device's; this module only moves meaning to and
  from bytes, so the device core never sees a CDR call.
  """
  @behaviour Tango.Wire

  alias Tango.{CDR, DevState, GIOP, Op}

  @command_inout ~w(command_inout command_inout_2 command_inout_4)

  # ---- read: bytes -> %Op{} ----------------------------------------------

  @impl true
  def read(recv) do
    case recv.(12) do
      {:ok, <<"GIOP", _maj, _min, flags, msgtype, size_b::binary-size(4)>>} ->
        order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big
        size = :binary.decode_unsigned(size_b, order)

        with {:ok, body} <- read_body(recv, size) do
          case GIOP.message_type(msgtype) do
            :request ->
              req = GIOP.parse_request(body, order)
              {:ok, req, to_op(req)}

            other ->
              {:error, {:unsupported_message, other}}
          end
        end

      {:ok, _not_giop} ->
        {:error, :bad_header}

      {:error, reason} ->
        {:error, reason}
    end
  end

  defp read_body(_recv, 0), do: {:ok, <<>>}
  defp read_body(recv, size), do: recv.(size)

  defp to_op(%{operation: op, object_key: key} = req) do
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

      op when op in @command_inout ->
        {command, o} = CDR.dec_string(req.args, req.args_offset, req.order)
        {{_tc, argin}, _o} = CDR.dec_any(req.args, o, req.order)
        %Op.CommandInout{target: key, command: command, argin: argin}

      "command_list_query_2" ->
        %Op.CommandListQuery{target: key}

      "command_query_2" ->
        {name, _o} = CDR.dec_string(req.args, req.args_offset, req.order)
        %Op.CommandQuery{target: key, command: name}

      "read_attributes_5" ->
        {names, _o} = CDR.dec_string_seq(req.args, req.args_offset, req.order)
        %Op.ReadAttributes{target: key, names: names}

      "write_attributes_4" ->
        {values, _o} = CDR.dec_attribute_value_4_seq(req.args, req.args_offset, req.order)
        %Op.WriteAttributes{target: key, values: values}

      "get_attribute_config_5" ->
        {names, _o} = CDR.dec_string_seq(req.args, req.args_offset, req.order)
        %Op.GetAttributeConfig{target: key, names: names, version: 5}

      "get_attribute_config_2" ->
        {names, _o} = CDR.dec_string_seq(req.args, req.args_offset, req.order)
        %Op.GetAttributeConfig{target: key, names: names, version: 2}

      "get_pipe_config_5" ->
        %Op.GetPipeConfig{target: key}

      "_is_a" ->
        {repo_id, _o} = CDR.dec_string(req.args, req.args_offset, req.order)
        %Op.IsA{target: key, repo_id: repo_id}

      "_non_existent" ->
        %Op.NonExistent{target: key}

      other ->
        %Op.Unknown{target: key, operation: other}
    end
  end

  # ---- encode_reply: %Reply{}/%Fault{} -> bytes --------------------------

  @impl true
  def encode_reply(%{response_expected: false}, _result), do: :noreply

  def encode_reply(%{request_id: id, operation: op}, %Tango.Reply{payload: payload}) do
    {status, return_fun} = encode_payload(op, payload)
    GIOP.encode_reply(id, status, return_fun)
  end

  def encode_reply(%{request_id: id}, %Tango.Fault{} = fault) do
    {status, return_fun} = encode_fault(fault)
    GIOP.encode_reply(id, status, return_fun)
  end

  defp encode_payload("ping", _), do: {:ok, & &1}
  defp encode_payload("_get_name", name), do: {:ok, &CDR.enc_string(&1, name)}
  defp encode_payload("_get_state", state), do: {:ok, &CDR.enc_ulong(&1, DevState.code(state))}
  defp encode_payload("_get_status", status), do: {:ok, &CDR.enc_string(&1, status)}
  defp encode_payload("_get_adm_name", name), do: {:ok, &CDR.enc_string(&1, name)}
  defp encode_payload("info", info), do: {:ok, &enc_dev_info(&1, info)}
  defp encode_payload(op, argout) when op in @command_inout, do: {:ok, &enc_argout(&1, argout)}

  defp encode_payload("command_list_query_2", cmds),
    do: {:ok, &CDR.enc_dev_cmd_info_2_seq(&1, cmds)}

  defp encode_payload("command_query_2", cmd), do: {:ok, &CDR.enc_dev_cmd_info_2(&1, cmd)}

  defp encode_payload("read_attributes_5", values),
    do: {:ok, &CDR.enc_attribute_value_5_seq(&1, values)}

  defp encode_payload("write_attributes_4", _), do: {:ok, & &1}

  defp encode_payload("get_attribute_config_5", configs),
    do: {:ok, &CDR.enc_attribute_config_5_seq(&1, configs)}

  defp encode_payload("get_attribute_config_2", configs),
    do: {:ok, &CDR.enc_attribute_config_2_seq(&1, configs)}

  # An empty sequence<PipeConfig>: just its length (0).
  defp encode_payload("get_pipe_config_5", _), do: {:ok, &CDR.enc_ulong(&1, 0)}
  defp encode_payload("_is_a", bool), do: {:ok, &CDR.enc_boolean(&1, bool)}
  defp encode_payload("_non_existent", bool), do: {:ok, &CDR.enc_boolean(&1, bool)}

  defp encode_fault(%Tango.Fault{kind: :system, id: id}),
    do: {:system_exception, &CDR.enc_system_exception(&1, id)}

  defp encode_fault(%Tango.Fault{kind: :user, exception: %Tango.DevFailed{} = e}),
    do: {:user_exception, &CDR.enc_dev_failed_exception(&1, e)}

  defp encode_fault(%Tango.Fault{kind: :user, exception: %Tango.MultiDevFailed{} = e}),
    do: {:user_exception, &CDR.enc_multi_dev_failed_exception(&1, e)}

  # Tango Device::info() -> DevInfo{dev_class, server_id, server_host, server_version, doc_url}.
  defp enc_dev_info(acc, info) do
    acc
    |> CDR.enc_string(info.dev_class)
    |> CDR.enc_string(info.server_id)
    |> CDR.enc_string(info.host)
    |> CDR.enc_long(info.server_version)
    |> CDR.enc_string(info.doc_url)
  end

  # Mirror the client's input convention: nil = DevVoid, bare binary = DevString.
  defp enc_argout(acc, nil), do: CDR.enc_any_void(acc)
  defp enc_argout(acc, v) when is_binary(v), do: CDR.enc_any_string(acc, v)
  defp enc_argout(acc, v), do: CDR.enc_any(acc, v)
end
