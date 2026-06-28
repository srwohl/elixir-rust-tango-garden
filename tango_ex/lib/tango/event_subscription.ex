defmodule Tango.EventSubscription do
  @moduledoc """
  Result of the Tango `ZmqEventSubscriptionChange` admin-device command — the
  ZMQ rendezvous a client needs before it can SUB to a device's events.

  The admin device returns a `DevVarLongStringArray`:

      lvalue = [tango_lib, idl_version, sub_hwm, rate, recovery_ivl, zmq_release]
      svalue = [heartbeat_endpoint, event_endpoint, <alternate pairs...>,
                event_topic, channel_name]

  `event_endpoint` + `event_topic` are what a SUB socket connects to and filters
  on for the actual event stream; `heartbeat_endpoint` + `channel_name` are the
  liveness channel. See `docs/04-findings-s8.md`.
  """

  @enforce_keys [:event_endpoint, :event_topic, :heartbeat_endpoint, :channel_name]
  defstruct [
    :device,
    :attribute,
    :event_type,
    :tango_lib,
    :idl_version,
    :sub_hwm,
    :rate,
    :recovery_ivl,
    :zmq_release,
    :heartbeat_endpoint,
    :event_endpoint,
    :event_topic,
    :channel_name,
    alternates: []
  ]

  @type t :: %__MODULE__{
          device: binary() | nil,
          attribute: binary() | nil,
          event_type: binary() | nil,
          tango_lib: integer() | nil,
          idl_version: integer() | nil,
          sub_hwm: integer() | nil,
          rate: integer() | nil,
          recovery_ivl: integer() | nil,
          zmq_release: integer() | nil,
          heartbeat_endpoint: binary(),
          event_endpoint: binary(),
          event_topic: binary(),
          channel_name: binary(),
          alternates: [%{heartbeat: binary(), event: binary()}]
        }

  @doc """
  Build an `EventSubscription` from the decoded `DevVarLongStringArray` returned
  by `ZmqEventSubscriptionChange`.
  """
  @spec from_reply(%{lvalue: [integer()], svalue: [binary()]}, keyword()) ::
          {:ok, t()} | {:error, term()}
  def from_reply(%{lvalue: lvalue, svalue: svalue}, ctx \\ []) do
    # svalue tail is always [event_topic, channel_name]; head is
    # [heartbeat, event | alternate pairs].
    case svalue do
      [heartbeat, event | rest] when length(rest) >= 2 ->
        {alt_flat, [event_topic, channel_name]} = Enum.split(rest, length(rest) - 2)

        {:ok,
         %__MODULE__{
           device: Keyword.get(ctx, :device),
           attribute: Keyword.get(ctx, :attribute),
           event_type: Keyword.get(ctx, :event_type),
           tango_lib: Enum.at(lvalue, 0),
           idl_version: Enum.at(lvalue, 1),
           sub_hwm: Enum.at(lvalue, 2),
           rate: Enum.at(lvalue, 3),
           recovery_ivl: Enum.at(lvalue, 4),
           zmq_release: Enum.at(lvalue, 5),
           heartbeat_endpoint: heartbeat,
           event_endpoint: event,
           event_topic: event_topic,
           channel_name: channel_name,
           alternates: pair_alternates(alt_flat)
         }}

      _ ->
        {:error, {:unexpected_subscription_reply, svalue}}
    end
  end

  defp pair_alternates(flat) do
    flat
    |> Enum.chunk_every(2)
    |> Enum.map(fn
      [hb, ev] -> %{heartbeat: hb, event: ev}
      [hb] -> %{heartbeat: hb, event: nil}
    end)
  end
end
