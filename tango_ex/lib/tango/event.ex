defmodule Tango.Event do
  @moduledoc """
  Tango ZMQ event: decode the multipart frames a device PUBs, and (via chumak)
  actually SUB to a live device's event stream.

  Wire format (reverse-engineered from cppTango, see `docs/04-findings-s8.md`):

    * **event** — 4 frames: `[topic, endian, CDR(ZmqCallInfo), data]`
    * **heartbeat** — 3 frames: `[topic, endian, CDR(ZmqCallInfo)]`

  `endian` is a single byte (1 = little, 0 = big). The data frame is prefixed
  with **8 bytes** (two `0xDEC0DEC0` padding longs) before the marshalled
  `AttributeValue_5`; `ZmqAttributeValue_5` has the exact field order of
  `AttributeValue_5`, so the body decodes with `Tango.CDR.dec_attribute_value_5/3`
  at offset 8.
  """
  alias Tango.{CallInfo, CDR}

  defstruct [:topic, :call_info, :attr_value, :value, :error, kind: :event]

  @type t :: %__MODULE__{
          kind: :event | :heartbeat,
          topic: binary(),
          call_info: CallInfo.t(),
          attr_value: map() | nil,
          value: term(),
          error: term()
        }

  # cppTango prefixes the event data frame with two 0xDEC0DEC0 padding longs so
  # the marshalled struct starts 8-byte aligned (its zero-copy scheme). We emit
  # the same little-endian padding and align the body to offset 8.
  @data_padding <<0xC0, 0xDE, 0xC0, 0xDE, 0xC0, 0xDE, 0xC0, 0xDE>>

  @doc """
  Build the 3 frames of a Tango ZMQ **heartbeat** message: `[topic, endian,
  CDR(ZmqCallInfo)]`. cppTango leaves the heartbeat's method_name/oid empty, so
  the default `CallInfo` matches.
  """
  @spec encode_heartbeat(binary()) :: [binary()]
  def encode_heartbeat(topic) do
    [topic, <<1>>, CallInfo.encode(%CallInfo{version: 1})]
  end

  @doc """
  Build the 4 frames of a Tango ZMQ **event** carrying an `AttributeValue_5`:
  `[topic, endian, CDR(ZmqCallInfo), padding <> CDR(AttributeValue_5)@8]`.
  `ctr` is the per-channel event counter cppTango increments per push.
  """
  @spec encode_event(binary(), non_neg_integer(), map()) :: [binary()]
  def encode_event(topic, ctr, attr_value_5) do
    call = CallInfo.encode(%CallInfo{version: 1, ctr: ctr, call_is_except: false})
    body = @data_padding <> CDR.encode_at(8, &CDR.enc_attribute_value_5(&1, attr_value_5))
    [topic, <<1>>, call, body]
  end

  @doc """
  Build the 4 frames of a Tango ZMQ **error event** (`call_is_except = true`),
  carrying a `DevErrorList`: `[topic, endian, CDR(ZmqCallInfo), padding <>
  CDR(DevError[])@8]`. cppTango fires these e.g. when polling stops on a subscribed
  attribute. The decode side already handles the except branch at offset 8.
  """
  @spec encode_error_event(binary(), non_neg_integer(), Tango.DevFailed.t()) :: [binary()]
  def encode_error_event(topic, ctr, %Tango.DevFailed{errors: errors}) do
    call = CallInfo.encode(%CallInfo{version: 1, ctr: ctr, call_is_except: true})
    body = @data_padding <> CDR.encode_at(8, &CDR.enc_dev_error_seq(&1, errors))
    [topic, <<1>>, call, body]
  end

  @doc "Decode the multipart frames of a Tango ZMQ event or heartbeat."
  @spec decode([binary()]) :: t()
  def decode([topic, endian, call_cdr]) do
    %__MODULE__{
      kind: :heartbeat,
      topic: topic,
      call_info: CallInfo.decode(call_cdr, endian_order(endian))
    }
  end

  def decode([topic, endian, call_cdr, data]) do
    order = endian_order(endian)
    call_info = CallInfo.decode(call_cdr, order)
    base = %__MODULE__{kind: :event, topic: topic, call_info: call_info}
    body = rebase_body(data, order)

    if call_info.call_is_except do
      {errors, _o} = CDR.dec_dev_error_seq(body, 8, order)
      %{base | error: Tango.DevFailed.new(errors)}
    else
      {attr_value, _o} = CDR.dec_attribute_value_5(body, 8, order)
      %{base | attr_value: attr_value, value: event_value(attr_value)}
    end
  end

  @doc """
  Connect a chumak SUB to a subscription's event endpoint, filter on its topic,
  and return the next decoded event (or `{:error, :timeout}`).

  Requires the vendored `chumak` app on the code path (see `scripts/mix.sh`).
  """
  @spec receive_one(Tango.EventSubscription.t(), keyword()) :: {:ok, t()} | {:error, term()}
  def receive_one(%Tango.EventSubscription{} = sub, opts \\ []) do
    timeout = Keyword.get(opts, :timeout, 10_000)

    ensure_chumak_path()

    # chumak's socket supervisor starts on demand from :chumak.socket/1, so we
    # don't Application.ensure_all_started/1 it — that fails when chumak is only
    # on the -pa code path (not a registered application).
    with {:ok, host, port} <- parse_endpoint(sub.event_endpoint),
         {:ok, socket} <- :chumak.socket(:sub) do
      :ok = :chumak.subscribe(socket, sub.event_topic)
      {:ok, _pid} = :chumak.connect(socket, :tcp, String.to_charlist(host), port)

      try do
        recv_multipart(socket, timeout)
      after
        # chumak sockets are gen_server processes with no public stop; kill the
        # short-lived socket so repeated subscriptions don't leak processes.
        if is_pid(socket), do: Process.exit(socket, :kill)
      end
    end
  end

  defp recv_multipart(socket, timeout) do
    task = Task.async(fn -> :chumak.recv_multipart(socket) end)

    case Task.yield(task, timeout) || Task.shutdown(task) do
      {:ok, {:ok, frames}} -> {:ok, decode(frames)}
      {:ok, other} -> {:error, other}
      nil -> {:error, :timeout}
    end
  end

  # mix does not honor ERL_FLAGS -pa, so add the vendored chumak ebin at runtime
  # (mirrors the ORBER_SHIM_EBIN pattern). Set CHUMAK_EBIN to the ebin dir.
  defp ensure_chumak_path do
    case System.get_env("CHUMAK_EBIN") do
      nil -> :ok
      dir -> Code.append_path(dir)
    end
  end

  defp endian_order(<<0, _::binary>>), do: :big
  defp endian_order(<<_, _::binary>>), do: :little

  # The data frame is prefixed with one or more 0xDEC0DEC0 padding words, and the
  # body is CDR-aligned as if its struct begins at offset 8 (cppTango's zero-copy
  # scheme). Strip the padding words, then re-base the struct to offset 8 so our
  # absolute-offset CDR decoder aligns 8-byte values correctly.
  defp rebase_body(data, order), do: <<0::64, strip_padding(data, order)::binary>>

  defp strip_padding(<<0xC0, 0xDE, 0xC0, 0xDE, rest::binary>>, :little),
    do: strip_padding(rest, :little)

  defp strip_padding(<<0xDE, 0xC0, 0xDE, 0xC0, rest::binary>>, :big),
    do: strip_padding(rest, :big)

  defp strip_padding(rest, _order), do: rest

  # Slice the read portion of the union value, like read_attribute's default.
  defp event_value(%{value: %{value: value}, r_dim: r_dim, data_format: data_format}) do
    value
    |> read_slice(r_dim)
    |> format(data_format)
  end

  defp event_value(_), do: nil

  defp read_slice(value, %{dim_x: x, dim_y: y}) when is_list(value) do
    Enum.take(value, read_count(x, y))
  end

  defp read_slice(value, %{dim_x: x, dim_y: y}) when is_binary(value) do
    binary_part(value, 0, read_count(x, y))
  end

  defp read_slice(value, _), do: value

  defp read_count(x, y) when y in [0, 1], do: max(x, 0)
  defp read_count(x, y), do: max(x * y, 0)

  defp format([value], :SCALAR), do: value
  defp format(value, _), do: value

  defp parse_endpoint("tcp://" <> rest) do
    case String.split(rest, ":", parts: 2) do
      [host, port] ->
        case Integer.parse(port) do
          {p, ""} -> {:ok, host, p}
          _ -> {:error, {:bad_endpoint_port, port}}
        end

      _ ->
        {:error, {:bad_endpoint, rest}}
    end
  end

  defp parse_endpoint(other), do: {:error, {:unsupported_endpoint, other}}
end
