defmodule Tango.DeviceProxy.Capture do
  @moduledoc """
  JSON fixture writer for live `Tango.DeviceProxy` interop probes.

  Capture is opt-in via `DeviceProxy` call options (`:capture_dir`) or the
  `TANGO_CAPTURE_DIR` environment variable. Files contain raw GIOP frame bytes
  as lowercase hex plus enough metadata to decide which GIOP profile a real
  cppTango/omniORB peer actually used.
  """

  @doc "Write one request/reply trace to `dir` and return `:ok` or `{:error, term}`."
  @spec write(binary(), Tango.DeviceProxy.t(), binary(), term(), map()) :: :ok | {:error, term()}
  def write(dir, dev, operation, outcome, trace)
      when is_binary(dir) and is_binary(operation) and is_map(trace) do
    File.mkdir_p!(dir)

    fixture = %{
      "captured_at" => DateTime.utc_now() |> DateTime.to_iso8601(),
      "device" => %{
        "name" => dev.name,
        "type_id" => dev.type_id,
        "idl_version" => Tango.DeviceProxy.idl_version(dev),
        "ior_profile_version" => version(dev.version),
        "host" => dev.host,
        "port" => dev.port,
        "object_key" => text(dev.object_key),
        "object_key_hex" => hex(dev.object_key)
      },
      "operation" => operation,
      "outcome" => outcome(outcome),
      "request" => frame(trace.request),
      "reply" => frame(trace.reply)
    }

    path = Path.join(dir, filename(operation, trace))

    case Jason.encode(fixture, pretty: true) do
      {:ok, json} -> File.write(path, json <> "\n")
      {:error, reason} -> {:error, reason}
    end
  end

  defp filename(operation, trace) do
    id = get_in(trace, [:request, :request_id]) || System.unique_integer([:positive])
    stamp = System.system_time(:microsecond)
    "#{stamp}-#{id}-#{sanitize(operation)}.giop.json"
  end

  defp sanitize(value) do
    value
    |> String.replace(~r/[^A-Za-z0-9_.-]+/, "_")
    |> String.trim("_")
  end

  defp frame(frame) do
    %{
      "version" => version(frame.version),
      "byte_order" => atom(frame.order),
      "message_type" => atom(frame.message_type),
      "request_id" => Map.get(frame, :request_id),
      "object_key" => text(Map.get(frame, :object_key)),
      "object_key_hex" => hex(Map.get(frame, :object_key)),
      "operation" => Map.get(frame, :operation),
      "reply_status" => atom(Map.get(frame, :status)),
      "reply_status_code" => Map.get(frame, :status_code),
      "flags" => Map.get(frame, :flags),
      "raw_hex" => hex(frame.raw),
      "body_hex" => hex(frame.body)
    }
    |> Enum.reject(fn {_k, v} -> is_nil(v) end)
    |> Map.new()
  end

  defp outcome({:ok, _body, _off, _order}), do: "ok"
  defp outcome({:error, reason}), do: %{"error" => inspect(reason)}
  defp outcome(other), do: inspect(other)

  defp atom(value) when is_atom(value), do: Atom.to_string(value)
  defp atom(value), do: value

  defp version({major, minor}), do: [major, minor]
  defp version(other), do: other

  defp hex(value) when is_binary(value), do: Base.encode16(value, case: :lower)
  defp hex(_), do: nil

  defp text(value) when is_binary(value) do
    if String.valid?(value), do: value, else: nil
  end

  defp text(value), do: value
end
