defmodule Tango.Db.Codec do
  @moduledoc """
  Pure encode/decode for the Tango Database device's `DevVarStringArray`
  commands (phase 08 DB client; see `docs/09-findings-polling.md` and the
  `db-client-plan` memory). The Database (`sys/database/2`) is itself a Tango
  device whose property commands speak a **count-prefixed** flat string array;
  cppTango's `DatabaseInternal.cpp` is the reference for every layout here.

  Keeping this pure (lists in, maps out — no sockets) is the robustness win: the
  parsing rules (notably the `n_values == 0` dummy `" "` placeholder) are fully
  unit-testable without a live Database. `Tango.Db` is the thin client that wraps
  these around `Tango.DeviceProxy`.

  ## Layouts

  `DbGetDeviceProperty` — argin `[device, prop, …]`; argout
  `[device, n_props, (name, n_values, value…)…]`. When `n_values == 0` the wire
  still carries a single dummy `" "` value to skip.

  `DbGetDeviceAttributeProperty2` — argin `[device, attr, …]`; argout
  `[device, n_attribs, (attr_name, n_props, (prop_name, n_values, value…)…)…]`
  (same `n_values == 0` dummy rule). The `…2` form is the modern one.

  `DbExportDevice` — argin `[name, ior, host, pid_string, version]`.
  `DbAddDevice` — argin `[server, name, class]`.
  """

  @doc "Argin for `DbGetDeviceProperty`: the device name followed by property names."
  @spec get_device_property_argin(binary(), [binary()]) :: [binary()]
  def get_device_property_argin(device, prop_names)
      when is_binary(device) and is_list(prop_names) do
    [device | prop_names]
  end

  @doc "Argin for `DbGetDeviceAttributeProperty2`: the device name followed by attribute names."
  @spec get_device_attribute_property_argin(binary(), [binary()]) :: [binary()]
  def get_device_attribute_property_argin(device, attr_names)
      when is_binary(device) and is_list(attr_names) do
    [device | attr_names]
  end

  @doc "Argin for `DbExportDevice`: `[name, ior, host, pid_string, version]`."
  @spec export_device_argin(binary(), binary(), binary(), binary(), binary()) :: [binary()]
  def export_device_argin(name, ior, host, pid_string, version) do
    [name, ior, host, pid_string, version]
  end

  @doc "Argin for `DbAddDevice`: `[server, name, class]`."
  @spec add_device_argin(binary(), binary(), binary()) :: [binary()]
  def add_device_argin(server, name, class), do: [server, name, class]

  @doc """
  Parse a `DbGetDeviceProperty` argout into
  `%{device: name, properties: %{prop_name => [value, …]}}`.

  An unset property comes back with `n_values == 0` (a single dummy value on the
  wire) and maps to `%{}` — i.e. it is simply absent from `:properties`.
  """
  @spec parse_device_property([binary()]) :: %{device: binary(), properties: map()}
  def parse_device_property([device, n_props | rest]) do
    {props, _leftover} = take_props(rest, to_int(n_props), %{})
    %{device: device, properties: props}
  end

  @doc """
  Parse a `DbGetDeviceAttributeProperty2` argout into
  `%{device: name, attributes: %{attr_name => %{prop_name => [value, …]}}}`.
  """
  @spec parse_device_attribute_property([binary()]) :: %{device: binary(), attributes: map()}
  def parse_device_attribute_property([device, n_attribs | rest]) do
    {attrs, _leftover} = take_attrs(rest, to_int(n_attribs), %{})
    %{device: device, attributes: attrs}
  end

  # ---- internals ---------------------------------------------------------

  # Consume `count` attribute blocks: each is `attr_name, n_props, <props>`.
  defp take_attrs(rest, 0, acc), do: {acc, rest}

  defp take_attrs([attr_name, n_props | rest], count, acc) do
    {props, rest} = take_props(rest, to_int(n_props), %{})
    take_attrs(rest, count - 1, Map.put(acc, attr_name, props))
  end

  # Consume `count` property blocks: each is `prop_name, n_values, <values | dummy>`.
  defp take_props(rest, 0, acc), do: {acc, rest}

  defp take_props([prop_name, n_values | rest], count, acc) do
    case to_int(n_values) do
      # cppTango writes one dummy " " value when a property has no values; skip it
      # and treat the property as absent (do not record an empty list).
      0 ->
        [_dummy | rest] = rest
        take_props(rest, count - 1, acc)

      n ->
        {values, rest} = Enum.split(rest, n)
        take_props(rest, count - 1, Map.put(acc, prop_name, values))
    end
  end

  defp to_int(s) when is_binary(s), do: String.to_integer(String.trim(s))
  defp to_int(n) when is_integer(n), do: n
end
