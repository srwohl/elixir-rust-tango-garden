defmodule TangoGleam.Proxy do
  @moduledoc false

  alias Tango.{CDR, DevFailed, GIOP, IOR, MultiDevFailed}

  alias TangoGleam.Scalar

  @qualities %{
    ATTR_VALID: :valid,
    ATTR_INVALID: :invalid,
    ATTR_ALARM: :alarm_quality,
    ATTR_CHANGING: :changing,
    ATTR_WARNING: :warning
  }

  def open_with_timeout(address, timeout) when timeout in 1..4_294_967_295 do
    with {:ok, endpoint} <- resolve(address, timeout), do: {:ok, {endpoint, timeout}}
  end

  def open_with_timeout(_, _), do: error(:invalid_argument, "timeout must be 1–4294967295 ms")

  def ping(proxy), do: request(proxy, "ping", & &1, fn _, _, _ -> {:ok, nil} end)
  def name(proxy), do: string_request(proxy, "_get_name")
  def status(proxy), do: string_request(proxy, "_get_status")

  def state(proxy) do
    request(proxy, "_get_state", & &1, fn bytes, offset, order ->
      {code, _} = CDR.dec_ulong(bytes, offset, order)
      Scalar.state_from_code(code)
    end)
  end

  def command(proxy, name, input) do
    with :ok <- check_name(name), {:ok, wire} <- Scalar.any(input) do
      invoke_command(proxy, name, wire, &Scalar.from_any/2)
    end
  end

  def read_attribute({%{idl: idl}, _} = proxy, name) do
    with :ok <- check_name(name), :ok <- check_attribute_version(idl) do
      {op, decode} =
        if idl == 4,
          do: {"read_attributes_4", &CDR.dec_attribute_value_4_seq/3},
          else: {"read_attributes_5", &CDR.dec_attribute_value_5_seq/3}

      request(
        proxy,
        op,
        fn acc ->
          acc
          |> CDR.enc_string_seq([name])
          |> CDR.enc_dev_source(:DEV)
          |> CDR.enc_clnt_ident_cpp()
        end,
        fn bytes, offset, order ->
          case decode.(bytes, offset, order) do
            {[attribute], _} -> scalar_attribute(attribute)
            _ -> error(:protocol_error, "expected exactly one attribute in reply")
          end
        end
      )
    end
  end

  def write_attribute({%{idl: idl}, _} = proxy, name, input) do
    with :ok <- check_name(name),
         :ok <- check_attribute_version(idl),
         {:ok, {_tag, union, value}} <- Scalar.input(input) do
      attribute = %{
        name: name,
        value: {union, [value]},
        data_format: :SCALAR,
        w_dim: %{dim_x: 1, dim_y: 0}
      }

      request(
        proxy,
        "write_attributes_4",
        fn acc ->
          acc |> CDR.enc_attribute_value_4_seq([attribute]) |> CDR.enc_clnt_ident_cpp()
        end,
        fn _, _, _ -> {:ok, nil} end
      )
    end
  end

  defp resolve({:ior, ref}, _), do: parse_ior(ref)

  defp resolve({:corbaloc, ref}, _) do
    case Regex.run(~r/\Acorbaloc:iiop:(?:1\.[012]@)?([^:\/?#]+):(\d{1,5})\/([^?#]+)\z/, ref) do
      [_, host, port, key] -> endpoint(host, String.to_integer(port), URI.decode(key), 5)
      _ -> error(:invalid_address, "expected corbaloc:iiop:host:port/object-key")
    end
  end

  defp resolve({:device, name}, timeout) do
    case String.split(System.get_env("TANGO_HOST", ""), ":", parts: 2) do
      [host, port] ->
        case Integer.parse(port) do
          {number, ""} -> resolve({:at_database, name, host, number}, timeout)
          _ -> error(:invalid_address, "TANGO_HOST must be host:port")
        end

      _ ->
        error(:invalid_address, "set TANGO_HOST to the Tango Database's host:port")
    end
  end

  defp resolve({:at_database, name, host, port}, timeout) do
    with :ok <- check_name(name), {:ok, database} <- endpoint(host, port, "database", 5) do
      if name == "sys/database/2" do
        {:ok, database}
      else
        invoke_command({database, timeout}, "DbImportDevice", {:dev_string, name}, fn
          _, %{lvalue: [0 | _]} -> error(:invalid_address, "device is not exported: #{name}")
          _, %{lvalue: [_ | _], svalue: [_, ior | _]} -> parse_ior(ior)
          _, _ -> error(:protocol_error, "unexpected DbImportDevice response")
        end)
      end
    end
  end

  defp parse_ior(ref) do
    with {:ok, ior} <- IOR.parse(ref),
         {:ok, profile} <- IOR.endpoint(ior) do
      version =
        case ior.type_id do
          "IDL:Tango/Device:" <> _ ->
            1

          "IDL:Tango/Device_" <> rest ->
            case Integer.parse(rest) do
              {v, ":" <> _} -> v
              _ -> 5
            end

          _ ->
            5
        end

      endpoint(profile.host, profile.port, profile.object_key, version)
    else
      {:error, reason} -> error(:invalid_address, "invalid IOR: #{inspect(reason)}")
    end
  rescue
    _ -> error(:invalid_address, "malformed IOR")
  end

  defp endpoint(host, port, key, idl) do
    if host != "" and Scalar.valid_text?(host) and port in 1..65_535 and key != "" do
      {:ok, %{host: host, port: port, key: key, idl: idl}}
    else
      error(:invalid_address, "expected a host, port in 1–65535, and nonempty object key")
    end
  end

  defp invoke_command(proxy, name, input, decode) do
    request(
      proxy,
      "command_inout",
      fn acc -> acc |> CDR.enc_string(name) |> CDR.enc_any(input) end,
      fn bytes, offset, order ->
        {{type_code, value}, _} = CDR.dec_any(bytes, offset, order)
        decode.(type_code, value)
      end
    )
  end

  defp string_request(proxy, op) do
    request(proxy, op, & &1, fn bytes, offset, order ->
      {value, _} = CDR.dec_string(bytes, offset, order)
      Scalar.decoded_text(value)
    end)
  end

  defp request({%{host: host, port: port, key: key}, timeout}, op, encode, decode) do
    body = key |> GIOP.request_argument_message_offset(op) |> CDR.encode_at(encode)

    case GIOP.connect(host, port, timeout) do
      {:ok, socket} ->
        try do
          # One request per socket, so request IDs need not be shared across calls.
          case GIOP.invoke(socket, 1, key, op, body, timeout) do
            {:ok, :ok, bytes, offset, order} ->
              decode.(bytes, offset, order)

            {:ok, :user_exception, bytes, offset, order} ->
              {failure, _} = CDR.dec_user_exception(bytes, offset, order)
              remote_failure(failure)

            {:ok, :system_exception, bytes, offset, order} ->
              {id, _} = CDR.dec_string(bytes, offset, order)
              error(:protocol_error, "#{op}: CORBA system exception #{inspect(id)}")

            {:ok, status, _, _, _} ->
              error(:protocol_error, "#{op}: #{inspect(status)}")

            {:error, reason} when is_atom(reason) and reason != :bad_giop_header ->
              error(:transport_error, "#{op}: #{inspect(reason)}")

            {:error, reason} ->
              error(:protocol_error, "#{op}: #{inspect(reason)}")
          end
        after
          :gen_tcp.close(socket)
        end

      {:error, reason} ->
        error(:transport_error, "#{host}:#{port}: #{inspect(reason)}")
    end
  rescue
    exception -> error(:protocol_error, "#{op}: #{Exception.message(exception)}")
  end

  defp scalar_attribute(%{err_list: [_ | _] = errors}), do: device_errors(errors)

  defp scalar_attribute(%{data_type: :dev_enum}),
    do: error(:unsupported, "enum attributes are not supported")

  defp scalar_attribute(%{
         quality: quality,
         data_format: format,
         value: %{type: union, value: raw}
       }) do
    case Map.fetch(@qualities, quality) do
      :error ->
        error(:protocol_error, "unknown attribute quality: #{inspect(quality)}")

      {:ok, q} when union == :ATT_NO_DATA or raw in [[], ""] ->
        error(:no_attribute_value, q)

      {:ok, _} when format != :SCALAR ->
        error(:unsupported, "only scalar attributes are supported")

      {:ok, q} ->
        with {:ok, scalar} <- Scalar.from_union(union, raw), do: {:ok, {:attribute, scalar, q}}
    end
  end

  defp remote_failure(%DevFailed{errors: errors}), do: device_errors(errors)

  defp remote_failure(%MultiDevFailed{errors: errors}),
    do: errors |> Enum.flat_map(& &1.errors) |> device_errors()

  defp remote_failure(other),
    do: error(:protocol_error, "unknown user exception: #{inspect(other)}")

  defp device_errors(errors) do
    error(
      :remote_failure,
      Enum.map(errors, fn e ->
        {:device_error, safe_text(e.reason), safe_text(e.desc), safe_text(e.origin),
         severity_name(e.severity)}
      end)
    )
  end

  defp severity_name(severity) when is_atom(severity), do: Atom.to_string(severity)
  defp severity_name(severity), do: inspect(severity)
  defp safe_text(bytes), do: if(String.valid?(bytes), do: bytes, else: inspect(bytes))

  defp check_name(name) do
    if name != "" and Scalar.valid_text?(name),
      do: :ok,
      else: error(:invalid_argument, "invalid empty or NUL-containing name")
  end

  defp check_attribute_version(idl) when idl >= 4, do: :ok

  defp check_attribute_version(idl),
    do: error(:unsupported, "attribute operations require Device_4+ (got Device_#{idl})")

  defp error(kind, details), do: {:error, {kind, details}}
end
