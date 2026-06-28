defmodule Tango.EventSubscriptionTest do
  use ExUnit.Case, async: true

  test "parses a minimal ZmqEventSubscriptionChange reply (no alternates)" do
    reply = %{
      lvalue: [1004, 5, 1000, 0, 0, 40205],
      svalue: [
        "tcp://127.0.0.1:45001",
        "tcp://127.0.0.1:45002",
        "tango://host:10000/sys/tg_test/1/double_scalar.idl5_change",
        "tango://host:10000/dserver/tangotest/test"
      ]
    }

    assert {:ok, sub} = Tango.EventSubscription.from_reply(reply)
    assert sub.tango_lib == 1004
    assert sub.idl_version == 5
    assert sub.sub_hwm == 1000
    assert sub.zmq_release == 40205
    assert sub.heartbeat_endpoint == "tcp://127.0.0.1:45001"
    assert sub.event_endpoint == "tcp://127.0.0.1:45002"
    assert sub.event_topic == "tango://host:10000/sys/tg_test/1/double_scalar.idl5_change"
    assert sub.channel_name == "tango://host:10000/dserver/tangotest/test"
    assert sub.alternates == []
  end

  test "parses a reply carrying alternate endpoint pairs" do
    reply = %{
      lvalue: [1004, 5, 1000, 0, 0, 40205],
      svalue: [
        "tcp://10.0.0.1:45001",
        "tcp://10.0.0.1:45002",
        "tcp://192.168.0.1:45001",
        "tcp://192.168.0.1:45002",
        "topic",
        "channel"
      ]
    }

    assert {:ok, sub} = Tango.EventSubscription.from_reply(reply)
    assert sub.heartbeat_endpoint == "tcp://10.0.0.1:45001"
    assert sub.event_endpoint == "tcp://10.0.0.1:45002"
    assert sub.event_topic == "topic"
    assert sub.channel_name == "channel"

    assert sub.alternates == [
             %{heartbeat: "tcp://192.168.0.1:45001", event: "tcp://192.168.0.1:45002"}
           ]
  end

  test "rejects a reply that is too short to hold topic + channel" do
    assert {:error, {:unexpected_subscription_reply, _}} =
             Tango.EventSubscription.from_reply(%{lvalue: [1004], svalue: ["only-one"]})
  end
end
