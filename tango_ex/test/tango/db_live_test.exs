defmodule Tango.DbLiveTest do
  @moduledoc """
  Integration smoke against a *live* Tango Database (excluded by default). Run it
  with the host's DB reachable from the test VM:

      DOCKER_NET=host ./scripts/mix.sh test --include live_db

  These assert *shape*, not specific values — the DB's contents are unknown, and
  the Database returns success with an empty/zero count for an unset or unknown
  property rather than faulting. Override the probe device with `TANGO_TEST_DEV`.
  """
  use ExUnit.Case, async: false

  @moduletag :live_db

  alias Tango.Db

  setup do
    host = System.get_env("TANGO_HOST") || "localhost:10000"
    device = System.get_env("TANGO_TEST_DEV") || "sys/database/2"

    case Db.connect(tango_host: host) do
      {:ok, db} ->
        on_exit(fn -> Db.close(db) end)
        {:ok, db: db, device: device}

      {:error, reason} ->
        flunk(
          "could not reach Tango Database at #{host}: #{inspect(reason)} " <>
            "(run with DOCKER_NET=host so the container can see the host DB)"
        )
    end
  end

  test "get_device_property returns a parsed shape for a real device", %{db: db, device: device} do
    assert {:ok, %{device: dev, properties: props}} =
             Db.get_device_property(db, device, ["polled_attr"])

    assert is_binary(dev)
    assert is_map(props)
  end

  test "get_device_property of an unknown property yields an empty map (no fault)", %{
    db: db,
    device: device
  } do
    assert {:ok, %{properties: props}} =
             Db.get_device_property(db, device, ["___tango_elixir_no_such_prop___"])

    assert props == %{}
  end

  test "get_device_attribute_property returns a parsed shape", %{db: db, device: device} do
    assert {:ok, %{device: dev, attributes: attrs}} =
             Db.get_device_attribute_property(db, device, ["State"])

    assert is_binary(dev)
    assert is_map(attrs)
  end
end
