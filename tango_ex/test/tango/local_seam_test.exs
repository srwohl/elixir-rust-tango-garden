defmodule Tango.LocalSeamTest do
  @moduledoc """
  B1.5 acceptance: the `{Local, Term}` adapter proves the `Tango.Transport` /
  `Tango.Wire` seam is real. The same `Tango.Server` instance runs a classic
  `{Tcp, GiopCdr}` listener *and* an in-VM `{Local, Term}` listener over the same
  per-device processes; a `Tango.LocalClient` speaking the `Tango.Op` algebra (no
  bytes) reaches the very device a stock `Tango.DeviceProxy` reaches over a socket.
  """
  use ExUnit.Case, async: true

  alias Tango.{LocalClient, Op}

  defmodule DemoDevice do
    @behaviour Tango.Device

    @impl true
    def init(opts),
      do: %{name: Keyword.fetch!(opts, :name), state: Keyword.get(opts, :state, :ON), counter: 0}

    @impl true
    def name(s), do: s.name

    @impl true
    def dev_state(s), do: s.state

    @impl true
    def status(s), do: "DemoDevice is #{s.state}"

    @impl true
    def command_inout("Echo", argin, s), do: {:ok, argin, s}

    def command_inout("Increment", _argin, s) do
      s = %{s | counter: s.counter + 1}
      {:ok, {:dev_long, s.counter}, s}
    end

    def command_inout(cmd, _argin, s) do
      failure =
        Tango.DevFailed.new([
          %Tango.DevError{
            reason: "API_CommandNotFound",
            severity: :ERR,
            desc: "No command #{cmd}",
            origin: "DemoDevice"
          }
        ])

      {:error, failure, s}
    end
  end

  setup do
    {:ok, sup} =
      Tango.Server.start_link(
        device: DemoDevice,
        device_args: [name: "sys/elixir/1", state: :RUNNING],
        object_key: "elixir/dev",
        local: true
      )

    {:ok, conn} = LocalClient.connect(Tango.Server.local_endpoint(sup))
    on_exit(fn -> LocalClient.close(conn) end)
    {:ok, sup: sup, conn: conn}
  end

  test "identity/command ops round-trip over the in-VM {Local, Term} seam", %{conn: conn} do
    assert %Tango.Reply{payload: nil} = LocalClient.call(conn, %Op.Ping{target: "elixir/dev"})

    assert %Tango.Reply{payload: "sys/elixir/1"} =
             LocalClient.call(conn, %Op.GetName{target: "elixir/dev"})

    assert %Tango.Reply{payload: :RUNNING} =
             LocalClient.call(conn, %Op.GetState{target: "elixir/dev"})

    assert %Tango.Reply{payload: "DemoDevice is RUNNING"} =
             LocalClient.call(conn, %Op.GetStatus{target: "elixir/dev"})

    assert %Tango.Reply{payload: "hi"} =
             LocalClient.call(conn, %Op.CommandInout{
               target: "elixir/dev",
               command: "Echo",
               argin: "hi"
             })
  end

  test "an unknown target yields an OBJECT_NOT_EXIST system fault over Term", %{conn: conn} do
    assert %Tango.Fault{kind: :system, id: "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0"} =
             LocalClient.call(conn, %Op.Ping{target: "no/such/key"})
  end

  test "a user-command failure crosses the seam as a DevFailed fault", %{conn: conn} do
    assert %Tango.Fault{
             kind: :user,
             exception: %Tango.DevFailed{errors: [%Tango.DevError{reason: "API_CommandNotFound"}]}
           } =
             LocalClient.call(conn, %Op.CommandInout{
               target: "elixir/dev",
               command: "Nope",
               argin: nil
             })
  end

  test "{Local, Term} and {Tcp, GiopCdr} address the same device process and state",
       %{sup: sup, conn: conn} do
    port = Tango.Server.port(sup)
    {:ok, dev} = Tango.DeviceProxy.new_from_corbaloc("corbaloc:iiop:127.0.0.1:#{port}/elixir/dev")

    # Interleave the two wires against the one counter: 1 (local), 2 (tcp), 3 (local).
    assert %Tango.Reply{payload: {:dev_long, 1}} =
             LocalClient.call(conn, %Op.CommandInout{
               target: "elixir/dev",
               command: "Increment",
               argin: nil
             })

    assert {:ok, 2} = Tango.DeviceProxy.command_inout(dev, "Increment", nil)

    assert %Tango.Reply{payload: {:dev_long, 3}} =
             LocalClient.call(conn, %Op.CommandInout{
               target: "elixir/dev",
               command: "Increment",
               argin: nil
             })
  end

  test "the in-VM transport serves many concurrent connections", %{sup: sup} do
    endpoint = Tango.Server.local_endpoint(sup)

    results =
      1..25
      |> Task.async_stream(
        fn _ ->
          {:ok, conn} = LocalClient.connect(endpoint)
          reply = LocalClient.call(conn, %Op.GetName{target: "elixir/dev"})
          LocalClient.close(conn)
          reply
        end,
        max_concurrency: 25,
        timeout: 10_000
      )
      |> Enum.map(fn {:ok, r} -> r end)

    assert Enum.all?(results, &match?(%Tango.Reply{payload: "sys/elixir/1"}, &1))
  end
end
