defmodule Tango.Wire.Tnp.Codec do
  @moduledoc false

  alias Tango.CDR

  @max_frame 65_536
  @types %{hello: 1, welcome: 2, open: 3, opened: 4, request: 5, reply: 6, fault: 7}
  @kinds Map.new(@types, fn {kind, number} -> {number, kind} end)
  @settings %{
    "negotiation" => "1",
    "version" => "1",
    "encoding" => "cdr",
    "byte_order" => "little"
  }
  @singletons Map.keys(@settings) ++ ~w(device server max_frame host pid reason)

  @type reply :: :empty | {:text, String.t()} | {:dev_var_long_array, [integer()]}

  def max_frame, do: @max_frame
  def settings, do: @settings

  def encode_frame(kind, id, payload) do
    length = 8 + IO.iodata_length(payload)

    case Map.fetch(@types, kind) do
      {:ok, type} when length <= @max_frame ->
        if valid_id?(kind, id) do
          {:ok, [<<length::32, type, 0, 0::16, id::32>>, payload]}
        else
          {:error, :invalid_frame_header}
        end

      {:ok, _type} ->
        {:error, :invalid_frame_length}

      :error ->
        {:error, :invalid_frame_header}
    end
  end

  def recv_frame(recv) do
    case recv.(4) do
      {:ok, <<length::32>>} when length in 8..@max_frame -> recv_body(recv, length - 8)
      {:ok, <<_::32>>} -> {:error, :invalid_frame_length}
      {:ok, _} -> {:error, :truncated_frame}
      {:error, _} = error -> error
    end
  end

  defp recv_body(recv, size) do
    with {:ok, <<type, 0, 0::16, id::32>>} <- recv_exact(recv, 8),
         {:ok, kind} <- Map.fetch(@kinds, type),
         true <- valid_id?(kind, id),
         {:ok, payload} <- recv_exact(recv, size) do
      {:ok, {kind, id, payload}}
    else
      {:error, _} = error -> error
      _ -> {:error, :invalid_frame_header}
    end
  end

  defp recv_exact(_recv, 0), do: {:ok, <<>>}

  defp recv_exact(recv, size) do
    case recv.(size) do
      {:ok, payload} when byte_size(payload) == size -> {:ok, payload}
      {:ok, _} -> {:error, :truncated_frame}
      {:error, :closed} -> {:error, :truncated_frame}
      {:error, _} = error -> error
    end
  end

  defp valid_id?(kind, id) when kind in [:hello, :welcome], do: id === 0
  defp valid_id?(:fault, 0), do: true
  defp valid_id?(_kind, id), do: is_integer(id) and id in 1..0xFFFFFFFF

  def record(pairs) do
    [
      <<length(pairs)::16>>
      | Enum.map(pairs, fn {key, value} ->
          [<<byte_size(key) + 1 + byte_size(value)::16>>, key, "=", value]
        end)
    ]
  end

  def fields(<<count::16, data::binary>>, required) do
    with {:ok, fields} <- entries(count, data, %{}),
         true <- Enum.all?(required, &Map.has_key?(fields, &1)) do
      {:ok, fields}
    else
      _ -> {:error, "Malformed"}
    end
  end

  def fields(_, _), do: {:error, "Malformed"}

  defp entries(0, <<>>, fields), do: {:ok, fields}

  defp entries(count, <<n::16, entry::binary-size(n), rest::binary>>, fields) when count > 0 do
    with true <- String.valid?(entry),
         [key, value] when key != "" <- :binary.split(entry, "="),
         false <- Map.has_key?(fields, key) do
      fields = if key in @singletons, do: Map.put(fields, key, value), else: fields
      entries(count - 1, rest, fields)
    else
      _ -> {:error, "Malformed"}
    end
  end

  defp entries(_, _, _), do: {:error, "Malformed"}

  def encode_request(target, operation) do
    <<>>
    |> CDR.enc_string(target)
    |> CDR.enc_string(operation)
    |> CDR.enc_ulong(0)
  end

  def decode_request(payload) do
    with {:ok, target, operation, off} <- request_header(payload) do
      finish_request(payload, off, target, operation)
    end
  end

  def decode_core_request(payload) do
    case request_header(payload) do
      {:ok, target, "command_inout", off} ->
        with {:ok, command, off} <- cdr_string(payload, off),
             {:ok, typecode, off} <- cdr_ulong(payload, off) do
          case typecode do
            0 -> finish_request(payload, off, target, {:command_inout, command})
            _ -> {:error, "Unsupported"}
          end
        end

      {:ok, target, operation, off} ->
        finish_request(payload, off, target, operation)

      {:error, _} = error ->
        error
    end
  end

  defp request_header(payload) do
    with {:ok, target, off} <- cdr_string(payload, 0),
         {:ok, operation, off} <- cdr_string(payload, off),
         {:ok, contexts, off} <- cdr_ulong(payload, off) do
      if contexts == 0, do: {:ok, target, operation, off}, else: {:error, "Unsupported"}
    end
  end

  defp finish_request(payload, off, target, operation) when off == byte_size(payload),
    do: {:ok, target, operation}

  defp finish_request(_payload, _off, _target, _operation), do: {:error, "Malformed"}

  def encode_reply(:empty), do: <<>>
  def encode_reply({:text, text}), do: CDR.enc_string(<<>>, text)
  def encode_reply({:dev_var_long_array, [_]} = value), do: CDR.enc_any(<<>>, value)

  def decode_text(payload) do
    case cdr_string(payload, 0) do
      {:ok, text, off} when off == byte_size(payload) -> {:ok, text}
      _ -> {:error, "Malformed"}
    end
  end

  # Alignment is relative to the payload, and the general CDR decoder assumes enough bytes.
  defp cdr_ulong(payload, off) when div(off + 3, 4) * 4 + 4 <= byte_size(payload) do
    {n, off} = CDR.dec_ulong(payload, off)
    {:ok, n, off}
  end

  defp cdr_ulong(_payload, _off), do: {:error, "Malformed"}

  defp cdr_string(payload, off) do
    with {:ok, n, off} when n > 0 and n <= byte_size(payload) - off <- cdr_ulong(payload, off),
         <<text::binary-size(n - 1), 0>> <- binary_part(payload, off, n),
         true <- String.valid?(text) and :binary.match(text, <<0>>) == :nomatch do
      {:ok, text, off + n}
    else
      _ -> {:error, "Malformed"}
    end
  end
end
