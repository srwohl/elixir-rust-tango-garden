defmodule Tango.DashboardTest do
  @moduledoc """
  B5 stage 4: the observability sidecar. `Tango.Observe` is a live read model over
  all running instances, and `Tango.Dashboard` is an opt-in Phoenix/LiveDashboard
  endpoint that renders it — proving the dashboard is a *consumer* of telemetry,
  not part of the wire-neutral runtime (it binds a port only when started).
  """
  use ExUnit.Case, async: false

  alias Tango.{Dashboard, Observe}

  defmodule Probe do
    use Tango.Device

    @impl true
    def init(opts), do: %{name: Keyword.fetch!(opts, :name)}
    @impl true
    def name(s), do: s.name
    @impl true
    def dev_state(_s), do: :ON
  end

  setup do
    {:ok, sup} =
      Tango.Server.start_link(
        device: Probe,
        device_args: [name: "test/obs/1"],
        object_key: "obs/dev"
      )

    # `Tango.Server.start_link` links to the test process, so the instance is torn
    # down with it — no manual stop needed (and stopping from on_exit races the link).
    {:ok, sup: sup}
  end

  describe "Tango.Observe" do
    test "enumerates live instances and their devices with mailbox metrics" do
      assert Enum.any?(Observe.instances(), &(&1.server_id == "ElixirServer/test"))

      devices = Observe.devices()
      probe = Enum.find(devices, &(&1.name == "test/obs/1"))

      assert probe.object_key == "obs/dev"
      assert probe.role == :device
      assert probe.dev_state == :ON
      assert is_integer(probe.mailbox)

      # The dserver admin device is observed too (role :admin).
      assert Enum.any?(devices, &(&1.role == :admin))
    end

    test "a stopped instance drops out of the read model", %{sup: sup} do
      assert Enum.any?(Observe.devices(), &(&1.name == "test/obs/1"))
      Supervisor.stop(sup)
      refute Enum.any?(Observe.devices(), &(&1.name == "test/obs/1"))
    end
  end

  describe "Tango.Dashboard (opt-in)" do
    test "serves the custom Tango page with live device rows" do
      {:ok, _dash} = Dashboard.start_link(port: 0)

      {:ok, {_ip, port}} = Bandit.PhoenixAdapter.server_info(Tango.Dashboard.Endpoint, :http)

      node_seg = node() |> to_string() |> URI.encode_www_form()
      resp = http_get(port, "/dashboard/#{node_seg}/tango")

      assert resp =~ ~r{HTTP/1\.1 200}
      assert String.contains?(resp, "test/obs/1")
    end
  end

  # A dependency-free HTTP/1.1 GET (the container's :httpc/:inets is unavailable).
  defp http_get(port, path) do
    {:ok, sock} = :gen_tcp.connect(~c"127.0.0.1", port, [:binary, active: false, packet: :raw])
    req = "GET #{path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    :ok = :gen_tcp.send(sock, req)
    resp = recv_all(sock, "")
    :gen_tcp.close(sock)
    resp
  end

  defp recv_all(sock, acc) do
    case :gen_tcp.recv(sock, 0, 5_000) do
      {:ok, data} -> recv_all(sock, acc <> data)
      {:error, :closed} -> acc
    end
  end

  test "Tango.Dashboard.Telemetry.metrics/0 returns Telemetry.Metrics definitions" do
    metrics = Tango.Dashboard.Telemetry.metrics()
    assert metrics != []
    assert Enum.all?(metrics, &is_struct/1)
    assert Enum.any?(metrics, &(&1.event_name == [:tango, :dispatch, :stop]))
  end
end
