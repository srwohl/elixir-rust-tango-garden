ExUnit.start()

defmodule TangoGleam.EventPublisherTest do
  use ExUnit.Case

  alias TangoGleam.{Proxy, Server}
  alias TangoGleam.Server.EventPublisher

  test "stopping the publisher closes both sockets and leaves the admin responsive" do
    assert {:ok, publisher} = Server.start_event_publisher("127.0.0.1:10000")
    command = "ZmqEventSubscriptionChange"
    args = {:string_array, ["info"]}

    definition =
      {:device, fn -> nil end, fn _ -> :on end, fn _ -> "Ready" end,
       [
         {:command, command, :string_array, :long_string_array,
          fn {:string_array, input}, state ->
            with {:ok, reply} <- EventPublisher.negotiate(publisher, input),
                 do: {:ok, {reply, state}}
          end}
       ], []}

    assert {:ok, admin} =
             Server.start({:config, "dserver/tangogleam/local", "DServer", 0}, definition)

    assert {:ok, proxy} = Proxy.open_with_timeout({:ior, Server.ior(admin)}, 2_000)

    assert {:ok,
            {:long_string_array, [_],
             ["Heartbeat: tcp://127.0.0.1:" <> heartbeat, "Event: tcp://127.0.0.1:" <> event]}} =
             Proxy.command(proxy, command, args)

    assert nil == EventPublisher.stop(publisher)

    for port <- [heartbeat, event] do
      assert {:error, :econnrefused} =
               :gen_tcp.connect({127, 0, 0, 1}, String.to_integer(port), [], 1_000)
    end

    assert {:error, {:remote_failure, [{:device_error, "API_EventSystemFailed", _, _, _}]}} =
             Proxy.command(proxy, command, args)

    assert {:ok, nil} = Proxy.ping(proxy)
  end
end
