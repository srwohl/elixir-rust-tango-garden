defmodule Tango.GIOP do
  @moduledoc """
  Minimal plain-Elixir GIOP/IIOP client — the "plain road" transport for
  `Tango.DeviceProxy`. No orber/CORBA dependency: builds a GIOP 1.0 Request on
  top of `Tango.CDR`, sends it over `:gen_tcp`, and parses the GIOP Reply.

  GIOP 1.0 is used because its Request/Reply bodies place the object key and
  operation inline with simple ≤4-byte alignment (no GIOP 1.2 TargetAddress union
  or 8-byte body alignment). We encode little-endian (header flag bit0 = 1) and
  honour whatever byte order the server replies in.

  Alignment note: CDR alignment in GIOP is relative to the start of the 12-byte
  message header. We preserve that origin for operation arguments and reply
  bodies so 8-byte values such as `double` align correctly.
  """
  alias Tango.CDR

  @magic "GIOP"
  @message_header_size 12
  @request 0
  @reply 1

  # ReplyStatusType
  @no_exception 0
  @user_exception 1
  @system_exception 2
  @location_forward 3

  @type order :: :little | :big

  @doc "Connect to an IIOP endpoint. Returns a passive binary socket."
  def connect(host, port, timeout \\ 5000) do
    :gen_tcp.connect(
      String.to_charlist(host),
      port,
      [:binary, active: false, packet: :raw],
      timeout
    )
  end

  @doc """
  Invoke a two-way operation. `body` is the CDR-encoded in-params (default none).
  Returns `{:ok, status_atom, reply_body, value_offset, order}`. Decode the
  return value from `reply_body` *at* `value_offset` (not a slice) so CDR
  alignment is preserved, using `order` (the server's byte order).
  """
  def invoke(sock, request_id, object_key, operation, body \\ <<>>, timeout \\ 5000) do
    case invoke_trace(sock, request_id, object_key, operation, body, timeout) do
      {:ok, status, reply_body, value_offset, order, _trace} ->
        {:ok, status, reply_body, value_offset, order}

      {:error, reason} ->
        {:error, reason}
    end
  end

  @doc """
  Invoke a two-way operation and return the same decoded reply as `invoke/6`,
  plus raw request/reply metadata suitable for live interop fixtures.

  The trace deliberately records the observed reply GIOP version and byte order
  rather than assuming the request profile is what a current cppTango peer uses.
  """
  def invoke_trace(sock, request_id, object_key, operation, body \\ <<>>, timeout \\ 5000) do
    msg = encode_request(request_id, object_key, operation, body)

    with :ok <- :gen_tcp.send(sock, msg),
         {:ok, header} <- :gen_tcp.recv(sock, 12, timeout),
         {:ok, parsed_header} <- parse_header(header),
         %{message_type: msgtype, size: size, order: order} = parsed_header,
         {:ok, rbody} <- recv_body(sock, size, timeout) do
      case msgtype do
        @reply ->
          {:ok, status, reply_body, value_offset, reply_order, reply_status_code} =
            parse_reply(rbody, order)

          {:ok, status, reply_body, value_offset, reply_order,
           trace(
             request_id,
             object_key,
             operation,
             msg,
             header,
             rbody,
             parsed_header,
             status,
             reply_status_code
           )}

        other ->
          {:error, {:unexpected_msg_type, other}}
      end
    end
  end

  # ---- request encoding --------------------------------------------------
  @doc false
  def encode_request(request_id, object_key, operation, body) do
    req = request_prefix(request_id, object_key, operation) <> body
    # GIOP 1.0 header, little-endian (flag bit0 = 1), message_type = Request
    <<@magic, 1, 0, 1, @request, byte_size(req)::little-unsigned-32>> <> req
  end

  @doc false
  def request_argument_offset(object_key, operation) do
    byte_size(request_prefix(0, object_key, operation))
  end

  @doc false
  def request_argument_message_offset(object_key, operation) do
    @message_header_size + request_argument_offset(object_key, operation)
  end

  defp request_prefix(request_id, object_key, operation) do
    <<>>
    # service_context: empty sequence
    |> CDR.enc_ulong(0)
    # request_id
    |> CDR.enc_ulong(request_id)
    # response_expected (two-way)
    |> CDR.enc_boolean(true)
    # object_key
    |> CDR.enc_octet_seq(object_key)
    # operation name
    |> CDR.enc_string(operation)
    # requesting_principal (empty)
    |> CDR.enc_octet_seq(<<>>)
  end

  # ---- server side: request parsing / reply encoding --------------------
  @doc """
  Parse a GIOP 1.0 Request message body (everything after the 12-byte header).

  Returns a map with `:request_id`, `:response_expected`, `:object_key`,
  `:operation`, the byte `:order`, plus `:args`/`:args_offset` for decoding the
  in-params: `args` is the body re-based behind a 12-byte placeholder so CDR
  alignment matches the original message origin (decode at `args_offset`).
  """
  def parse_request(body, order) do
    {_svc, o} = skip_service_contexts(body, 0, order)
    {request_id, o} = CDR.dec_ulong(body, o, order)
    {response_expected, o} = CDR.dec_boolean(body, o)
    {object_key, o} = CDR.dec_octet_seq(body, o, order)
    {operation, o} = CDR.dec_string(body, o, order)
    {_principal, o} = CDR.dec_octet_seq(body, o, order)

    %{
      request_id: request_id,
      response_expected: response_expected,
      object_key: object_key,
      operation: operation,
      order: order,
      args: <<0::size(@message_header_size * 8), body::binary>>,
      args_offset: o + @message_header_size
    }
  end

  @doc """
  Encode a GIOP 1.0 Reply. `status` is `:ok`/`:user_exception`/
  `:system_exception`/`:location_forward`; `return_fun` appends the reply body
  to the accumulator (already aligned to the message origin).
  """
  def encode_reply(request_id, status, return_fun) when is_function(return_fun, 1) do
    code = reply_status_code(status)

    reply =
      CDR.encode_at(@message_header_size, fn acc ->
        acc
        |> CDR.enc_ulong(0)
        |> CDR.enc_ulong(request_id)
        |> CDR.enc_ulong(code)
        |> return_fun.()
      end)

    <<@magic, 1, 0, 1, @reply, byte_size(reply)::little-unsigned-32>> <> reply
  end

  @doc "Classify a GIOP message type byte (request side cares about :request)."
  def message_type(@request), do: :request
  def message_type(@reply), do: :reply
  def message_type(other), do: {:other, other}

  defp reply_status_code(:ok), do: @no_exception
  defp reply_status_code(:user_exception), do: @user_exception
  defp reply_status_code(:system_exception), do: @system_exception
  defp reply_status_code(:location_forward), do: @location_forward

  # ---- header / reply parsing -------------------------------------------
  @doc false
  def parse_header(<<@magic, maj, min, flags, msgtype, size_be::binary-size(4)>> = raw) do
    order = if Bitwise.band(flags, 1) == 1, do: :little, else: :big

    size =
      case order do
        :little -> :binary.decode_unsigned(size_be, :little)
        :big -> :binary.decode_unsigned(size_be, :big)
      end

    {:ok,
     %{
       raw: raw,
       version: {maj, min},
       flags: flags,
       message_type: msgtype,
       message_type_name: message_type(msgtype),
       size: size,
       order: order
     }}
  end

  def parse_header(_), do: {:error, :bad_giop_header}

  defp recv_body(_sock, 0, _t), do: {:ok, <<>>}
  defp recv_body(sock, size, t), do: :gen_tcp.recv(sock, size, t)

  defp parse_reply(body, order) do
    # ReplyHeader_1_0: service_context, request_id, reply_status
    {_svc, o} = skip_service_contexts(body, 0, order)
    {_req_id, o} = CDR.dec_ulong(body, o, order)
    {status, o} = CDR.dec_ulong(body, o, order)

    atom =
      case status do
        @no_exception -> :ok
        @user_exception -> :user_exception
        @system_exception -> :system_exception
        @location_forward -> :location_forward
        _ -> :unknown
      end

    # Return a body whose offsets are relative to the full GIOP message. The
    # 12-byte header matters for 8-byte CDR alignment (double, long long).
    {:ok, atom, <<0::size(@message_header_size * 8), body::binary>>, o + @message_header_size,
     order, status}
  end

  defp trace(
         request_id,
         object_key,
         operation,
         request_raw,
         reply_header,
         reply_body,
         reply_header_meta,
         reply_status,
         reply_status_code
       ) do
    <<_::binary-size(@message_header_size), request_body::binary>> = request_raw

    %{
      request: %{
        version: {1, 0},
        order: :little,
        message_type: :request,
        request_id: request_id,
        object_key: object_key,
        operation: operation,
        raw: request_raw,
        body: request_body
      },
      reply: %{
        version: reply_header_meta.version,
        flags: reply_header_meta.flags,
        order: reply_header_meta.order,
        message_type: reply_header_meta.message_type_name,
        status: reply_status,
        status_code: reply_status_code,
        raw: reply_header <> reply_body,
        body: reply_body
      }
    }
  end

  # IOP::ServiceContextList = sequence<ServiceContext{ulong id; seq<octet> data}>
  defp skip_service_contexts(bin, off, order) do
    {n, o} = CDR.dec_ulong(bin, off, order)

    Enum.reduce(1..n//1, {nil, o}, fn _, {_, acc_o} ->
      {_id, o1} = CDR.dec_ulong(bin, acc_o, order)
      {_data, o2} = CDR.dec_octet_seq(bin, o1, order)
      {nil, o2}
    end)
  end
end
