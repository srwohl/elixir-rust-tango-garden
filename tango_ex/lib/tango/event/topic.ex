defmodule Tango.Event.Topic do
  @moduledoc """
  cppTango event-topic strings (phase 08, B3), shared by the poller (publisher) and
  the ZMQ bridge (subscriber) so the two never drift.

  Mirrors `ZmqEventSupplier::create_full_event_name`: a data-event topic is
  `<fqdn><device>/<attr>.<event_type>` lower-cased; the heartbeat and channel names
  hang off `dserver/<server_id>`. The `fqdn` prefix is whatever cppTango derives
  from `TANGO_HOST` (e.g. `tango://host:10000/`); only self-consistency matters,
  since a subscriber filters on exactly the topic we return.
  """

  @spec event(binary(), binary(), binary(), binary()) :: binary()
  def event(fqdn, device, attr, event_type),
    do: String.downcase("#{fqdn}#{device}/#{attr}.#{event_type}")

  @spec heartbeat(binary(), binary()) :: binary()
  def heartbeat(fqdn, server_id), do: String.downcase("#{fqdn}dserver/#{server_id}.heartbeat")

  @spec channel(binary(), binary()) :: binary()
  def channel(fqdn, server_id), do: String.downcase("#{fqdn}dserver/#{server_id}")

  # cppTango sends the idl-prefixed form ("idl5_change") to IDL>=5 clients; the
  # bare form ("change") is the legacy name. Accept either, emit the modern one.
  @spec idl_event_type(binary()) :: binary()
  def idl_event_type("idl" <> _ = e), do: e
  def idl_event_type(event), do: "idl5_" <> event
end
