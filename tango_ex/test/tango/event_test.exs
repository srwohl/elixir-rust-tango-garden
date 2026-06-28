defmodule Tango.EventTest do
  use ExUnit.Case, async: true
  alias Tango.{CallInfo, CDR}

  # One 0xDEC0DEC0 padding word (little-endian) as the live cppTango device emits;
  # the body is then CDR-aligned as if the struct starts at offset 8.
  @data_prefix <<0xC0, 0xDE, 0xC0, 0xDE>>

  # Marshal a body the way cppTango does: aligned to an offset-8 origin, then
  # carried after the padding word(s) on the wire.
  defp wire_body(encode_fun) do
    aligned = encode_fun.(<<0::64>>)
    struct_bytes = binary_part(aligned, 8, byte_size(aligned) - 8)
    @data_prefix <> struct_bytes
  end

  defp call_cdr(opts \\ []) do
    CallInfo.encode(%CallInfo{
      version: 1,
      ctr: Keyword.get(opts, :ctr, 7),
      method_name: Keyword.get(opts, :method, "double_scalar"),
      oid: "",
      call_is_except: Keyword.get(opts, :except, false)
    })
  end

  test "decodes a 4-frame scalar attribute event" do
    attr = %{
      value: {:ATT_DOUBLE, [3.25, 0.0]},
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 5,
      time: %{tv_sec: 1, tv_usec: 2, tv_nsec: 0},
      name: "double_scalar",
      r_dim: %{dim_x: 1, dim_y: 0},
      w_dim: %{dim_x: 1, dim_y: 0},
      err_list: []
    }

    data = wire_body(&CDR.enc_attribute_value_5(&1, attr))

    frames = [
      "tango://h:10000/sys/tg_test/1/double_scalar.idl5_periodic",
      <<1>>,
      call_cdr(),
      data
    ]

    event = Tango.Event.decode(frames)
    assert event.kind == :event
    assert event.topic =~ "double_scalar"
    assert event.call_info.method_name == "double_scalar"
    assert event.value == 3.25
    assert event.attr_value.quality == :ATTR_VALID
    assert event.attr_value.r_dim == %{dim_x: 1, dim_y: 0}
    assert event.error == nil
  end

  test "decodes a 3-frame heartbeat" do
    frames = ["tango://h:10000/dserver/tangotest/test", <<1>>, call_cdr(method: "heartbeat")]

    event = Tango.Event.decode(frames)
    assert event.kind == :heartbeat
    assert event.call_info.method_name == "heartbeat"
    assert event.attr_value == nil
  end

  test "encode_event round-trips through decode (server framing)" do
    attr = %{
      value: {:ATT_DOUBLE, [42.5]},
      quality: :ATTR_VALID,
      data_format: :SCALAR,
      data_type: 5,
      time: %{tv_sec: 11, tv_usec: 0, tv_nsec: 0},
      name: "double_scalar",
      r_dim: %{dim_x: 1, dim_y: 0},
      w_dim: %{dim_x: 0, dim_y: 0},
      err_list: []
    }

    topic = "tango://h:10000/sys/elixir/1/double_scalar.idl5_change"
    frames = Tango.Event.encode_event(topic, 9, attr)

    assert length(frames) == 4
    event = Tango.Event.decode(frames)
    assert event.kind == :event
    assert event.topic == topic
    assert event.call_info.ctr == 9
    assert event.call_info.version == 1
    assert event.value == 42.5
    assert event.attr_value.name == "double_scalar"
    assert event.error == nil
  end

  test "encode_heartbeat round-trips through decode (server framing)" do
    topic = "tango://h:10000/dserver/elixirserver/test.heartbeat"
    frames = Tango.Event.encode_heartbeat(topic)

    assert length(frames) == 3
    event = Tango.Event.decode(frames)
    assert event.kind == :heartbeat
    assert event.topic == topic
    assert event.call_info.version == 1
  end

  test "decodes an exception event into a DevFailed" do
    errors = [
      %Tango.DevError{
        reason: "API_EventTimeout",
        severity: :ERR,
        desc: "Event channel timeout",
        origin: "ZmqEventSupplier"
      }
    ]

    data = wire_body(&CDR.enc_dev_error_seq(&1, errors))
    frames = ["topic", <<1>>, call_cdr(except: true), data]

    event = Tango.Event.decode(frames)
    assert event.kind == :event
    assert %Tango.DevFailed{errors: [error]} = event.error
    assert error.reason == "API_EventTimeout"
    assert event.value == nil
  end
end
