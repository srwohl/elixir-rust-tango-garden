defmodule Tango.Db do
  @moduledoc """
  Tango Database client (phase 08). The Database is itself a Tango device
  (`sys/database/2`); this is the Elixir-native equivalent of cppTango's
  `Tango::Database` (a `DeviceProxy` subclass) — one handle that reads device and
  attribute properties and, optionally, registers/exports a device. See
  `docs/09-findings-polling.md` and the `db-client-plan` memory.

  It wraps `Tango.DeviceProxy` to `sys/database/2` and the pure
  `Tango.Db.Codec`. A connection is *one-shot* for boot-time reads (the
  cppTango-faithful path: connect, read config, done); pass the resolved handle
  to the read functions and `close/1` when finished.

      {:ok, db} = Tango.Db.connect(tango_host: "localhost:10000")
      {:ok, %{properties: props}} = Tango.Db.get_device_property(db, "a/b/c", ["polled_attr"])
      Tango.Db.close(db)

  Reads return `{:ok, parsed}` / `{:error, reason}`; an unset property simply
  yields an empty `:properties`/`:attributes` map (the Database returns success
  with a zero count, not a fault), so callers graceful-degrade naturally.
  """

  alias Tango.Db.Codec
  alias Tango.DeviceProxy

  @typep db :: DeviceProxy.t()

  @doc """
  Open a handle to the Tango Database. Accepts the same address options as
  `Tango.DeviceProxy.new/2`: `:tango_host`, `:host` + `:port`, or `TANGO_HOST`.
  """
  @spec connect(keyword()) :: {:ok, db()} | {:error, term()}
  def connect(opts \\ []) do
    DeviceProxy.new("sys/database/2", opts)
  end

  @doc "Close a Database handle's retained socket, if any."
  @spec close(db()) :: :ok
  def close(db), do: DeviceProxy.close(db)

  @doc """
  Read free (device-level) properties via `DbGetDeviceProperty`, returning
  `{:ok, %{device:, properties: %{name => [value, …]}}}`. Unset properties are
  absent from the map.
  """
  @spec get_device_property(db(), binary(), [binary()], keyword()) ::
          {:ok, %{device: binary(), properties: map()}} | {:error, term()}
  def get_device_property(db, device, prop_names, opts \\ [])
      when is_binary(device) and is_list(prop_names) do
    argin = Codec.get_device_property_argin(device, prop_names)

    with {:ok, list} <- command_string_array(db, "DbGetDeviceProperty", argin, opts) do
      {:ok, Codec.parse_device_property(list)}
    end
  end

  @doc """
  Read attribute properties via `DbGetDeviceAttributeProperty2` (the modern
  form), returning
  `{:ok, %{device:, attributes: %{attr => %{prop => [value, …]}}}}`.
  """
  @spec get_device_attribute_property(db(), binary(), [binary()], keyword()) ::
          {:ok, %{device: binary(), attributes: map()}} | {:error, term()}
  def get_device_attribute_property(db, device, attr_names, opts \\ [])
      when is_binary(device) and is_list(attr_names) do
    argin = Codec.get_device_attribute_property_argin(device, attr_names)

    with {:ok, list} <-
           command_string_array(db, "DbGetDeviceAttributeProperty2", argin, opts) do
      {:ok, Codec.parse_device_attribute_property(list)}
    end
  end

  @doc """
  Define a device in the Database via `DbAddDevice` (`[server, name, class]`).
  Writes to the Database — only used by opt-in registration.
  """
  @spec add_device(db(), binary(), binary(), binary(), keyword()) :: :ok | {:error, term()}
  def add_device(db, server, name, class, opts \\ []) do
    argin = Codec.add_device_argin(server, name, class)
    void_command(db, "DbAddDevice", argin, opts)
  end

  @doc """
  Export a running instance's IOR via `DbExportDevice`
  (`[name, ior, host, pid_string, version]`). Writes to the Database.
  """
  @spec export_device(db(), binary(), binary(), binary(), binary(), binary(), keyword()) ::
          :ok | {:error, term()}
  def export_device(db, name, ior, host, pid_string, version, opts \\ []) do
    argin = Codec.export_device_argin(name, ior, host, pid_string, version)
    void_command(db, "DbExportDevice", argin, opts)
  end

  @doc "Assign `device_alias` to an existing device."
  def put_device_alias(db, device, device_alias, opts \\ [])
      when is_binary(device) and is_binary(device_alias) do
    void_command(db, "DbPutDeviceAlias", [device, device_alias], opts)
  end

  @doc "Mark a device offline and withdraw its endpoint offer."
  def unexport_device(db, device, opts \\ []) when is_binary(device) do
    case DeviceProxy.command_inout(db, "DbUnExportDevice", device, opts) do
      {:ok, _} -> :ok
      {:error, reason} -> {:error, reason}
    end
  end

  @doc "Publish an offer with `:device`, `:host`, `:pid`, `:version`, `:endpoints`, and optional `:ior`."
  def export_device_endpoints(db, offer, opts \\ []) do
    with {:ok, argin} <- Codec.export_device_endpoints_argin(offer) do
      void_command(db, "DbExportDeviceEndpoints", argin, opts)
    end
  end

  @doc "Discover ordered candidates and diagnostics for a device name or alias over Database IIOP."
  def import_device_endpoints(db, device, opts \\ []) do
    with {:ok, argin} <- Codec.import_device_endpoints_argin(device, opts),
         {:ok, lines} <- command_string_array(db, "DbImportDeviceEndpoints", argin, opts) do
      Codec.parse_device_endpoints(lines)
    end
  end

  # A DevVarStringArray-in / DEV_VOID-out Database write (DbAddDevice/DbExportDevice):
  # any successful reply (a void argout) means the write applied.
  defp void_command(db, command, argin, opts) do
    case DeviceProxy.command_inout(db, command, {:dev_var_string_array, argin}, opts) do
      {:ok, _} -> :ok
      {:error, reason} -> {:error, reason}
    end
  end

  # Run a DevVarStringArray-in/DevVarStringArray-out Database command, normalising
  # the decoded argout to a plain list of strings for the codec.
  defp command_string_array(db, command, argin, opts) do
    case DeviceProxy.command_inout(db, command, {:dev_var_string_array, argin}, opts) do
      {:ok, %{type: :dev_var_string_array, value: list}} -> {:ok, list}
      {:ok, other} -> {:error, {:unexpected_db_reply, command, other}}
      {:error, reason} -> {:error, reason}
    end
  end
end
