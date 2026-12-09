defmodule Tango.Wire.Tnp.Session do
  @moduledoc """
  Connection-neutral TNP/1 session. The request decoder and invocation callback
  select the operation slice without duplicating framing or negotiation.
  """

  alias Tango.Wire.Tnp.Codec

  @settings Codec.settings()
  @setting_keys Map.keys(@settings)
  @max_payload Codec.max_frame() - 8
  @max_reason_size @max_payload - 4 - byte_size("reason=")

  @doc "Serve one TNP/1 session with the supplied target resolver, decoder and invoker."
  @spec serve(
          Tango.Transport.conn(),
          %{
            required(:server_id) => String.t(),
            required(:resolve) => (String.t() ->
                                     {:ok, target} | {:error, binary()}),
            optional(any()) => any()
          },
          (binary() -> {:ok, String.t(), operation} | {:error, binary()}),
          (target, operation -> {:ok, Codec.reply()} | {:error, binary()})
        ) :: :ok | {:error, term()}
        when target: var, operation: var
  def serve(conn, %{server_id: server_id, resolve: resolve}, decode, invoke) do
    with {:ok, welcome} <- welcome(server_id) do
      loop(conn, welcome, {decode, resolve, invoke}, :initial)
    end
  end

  defp welcome(server) when is_binary(server) and byte_size(server) in 1..@max_payload do
    data =
      Codec.record(
        Map.to_list(@settings) ++
          [
            {"server", server},
            {"max_frame", Integer.to_string(Codec.max_frame())},
            {"pid", System.pid()}
          ]
      )

    if String.valid?(server) and :binary.match(server, <<0>>) == :nomatch and
         IO.iodata_length(data) <= @max_payload,
       do: {:ok, data},
       else: {:error, :invalid_server_id}
  end

  defp welcome(_server), do: {:error, :invalid_server_id}

  defp loop(conn, welcome, adapter, phase) do
    case Codec.recv_frame(conn.recv) do
      {:ok, {:fault, 0, _}} ->
        {:error, :invalid_frame_header}

      {:ok, {kind, id, payload}} ->
        {response, data, next_phase} =
          case exchange(kind, payload, welcome, adapter, phase) do
            {:error, reason} -> {:fault, fault_payload(reason), phase}
            reply -> reply
          end

        with {:ok, frame} <- Codec.encode_frame(response, id, data),
             :ok <- conn.send.(frame) do
          loop(conn, welcome, adapter, next_phase)
        end

      {:error, :closed} ->
        :ok

      {:error, _} = error ->
        error
    end
  end

  defp exchange(:hello, payload, welcome, _adapter, :initial) do
    with {:ok, fields} <- Codec.fields(payload, @setting_keys) do
      if Map.take(fields, @setting_keys) == @settings,
        do: {:welcome, welcome, :negotiated},
        else: {:error, "Unsupported"}
    end
  end

  defp exchange(:open, payload, _welcome, {_decode, resolve, _invoke}, phase)
       when phase in [:negotiated, :opened] do
    with {:ok, %{"device" => device}} <- Codec.fields(payload, ["device"]),
         {:ok, _target} <- resolve.(device) do
      {:opened, Codec.record([{"device", device}]), :opened}
    end
  end

  defp exchange(:request, payload, _welcome, {decode, resolve, invoke}, :opened) do
    with {:ok, device, operation} <- decode.(payload),
         {:ok, target} <- resolve.(device),
         {:ok, reply} <- invoke.(target, operation) do
      {:reply, Codec.encode_reply(reply), :opened}
    end
  end

  defp exchange(_, _, _, _, _), do: {:error, "Malformed"}

  defp fault_payload(reason)
       when is_binary(reason) and byte_size(reason) in 1..@max_reason_size do
    if String.valid?(reason), do: Codec.record([{"reason", reason}]), else: fault_payload(nil)
  end

  defp fault_payload(_reason), do: Codec.record([{"reason", "DeviceError"}])
end
