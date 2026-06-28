defmodule Tango.Polling.Source do
  @moduledoc """
  The **polling-configuration port** (phase 08, B3). cppTango stores polling as
  device properties in the Tango database (`polled_attr` = alternating
  `[attr, period_ms, …]`, read at boot by `DServer::polling_configure`; see
  `docs/09-findings-polling.md`). This behaviour is that source, abstracted:

    * `Tango.Polling.Source.Declared` — periods come from the `Tango.Server`
      options (a `polled_attr`-shaped per-device list). The in-process equivalent
      of the DB property; what this pass uses.
    * `Tango.Polling.Source.Db` — read the real `polled_attr` property from the
      live Tango Database. Stubbed here; lands with the DB client later. Because it
      produces the *same* `polled_object` shape, it is a drop-in.

  `polled_objects/1` returns what to start a `Tango.Attr.Poller` for; the device's
  Tango *name* and the event topic are resolved by the poller from the live
  Registry, so a source only needs the `object_key`.
  """

  @typedoc "One object to poll, independent of where the config came from."
  @type polled_object :: %{
          object_key: binary(),
          type: :attribute | :command,
          name: binary(),
          period_ms: pos_integer(),
          abs_change: number() | nil,
          rel_change: number() | nil
        }

  @callback polled_objects(ctx :: map()) :: [polled_object()]
end

defmodule Tango.Polling.Source.Declared do
  @moduledoc """
  Declared polling source (B3): each `Tango.Server` device entry may carry a
  `polled_attr:` list of `%{name:, period_ms:, abs_change:, rel_change:}` maps — the
  in-process mirror of the DB `polled_attr` property.
  """
  @behaviour Tango.Polling.Source

  @impl true
  def polled_objects(%{device_entries: entries}) do
    for entry <- entries, spec <- Keyword.get(entry, :polled_attr, []) do
      %{
        object_key: Keyword.fetch!(entry, :object_key),
        type: Map.get(spec, :type, :attribute),
        name: Map.fetch!(spec, :name),
        period_ms: Map.get(spec, :period_ms, 1000),
        abs_change: Map.get(spec, :abs_change),
        rel_change: Map.get(spec, :rel_change)
      }
    end
  end
end

defmodule Tango.Polling.Source.Db do
  @moduledoc """
  Database polling source (phase 08): read each device's `polled_attr` property
  from the live Tango Database with `Tango.Db`, exactly as cppTango's
  `DServer::polling_configure` does at startup (see `docs/09-findings-polling.md`).

  `polled_attr` is a flat alternating list `[attr, period_ms, …]`; change
  thresholds come from the per-attribute `abs_change` / `rel_change` properties.
  The result is the same `polled_object` shape `Declared` produces, so it is a
  drop-in: `Tango.Server` selects it with `polling_source: Tango.Polling.Source.Db`.

  The read is one-shot and fully graceful — a Database that is down or a device
  with no polling config yields `[]` (or that device contributes nothing), so a
  boot never fails on the Database. `ctx` carries `:device_entries` and the
  `:tango_host` the Database is reached through.
  """
  @behaviour Tango.Polling.Source

  require Logger

  alias Tango.Db

  @impl true
  def polled_objects(%{device_entries: entries} = ctx) do
    case Db.connect(db_opts(ctx)) do
      {:ok, db} ->
        try do
          Enum.flat_map(entries, &device_polled_objects(db, &1))
        after
          Db.close(db)
        end

      {:error, _reason} ->
        []
    end
  rescue
    # A Database fault / decode error must not break boot — runtime subscriptions
    # still auto-start pollers on demand. Log so the degrade is never silent (a
    # caller-side bug shows up here instead of vanishing as "polling mysteriously off").
    e ->
      Logger.warning("Tango.Polling.Source.Db: no boot polling — #{Exception.message(e)}")
      []
  end

  defp device_polled_objects(db, entry) do
    object_key = Keyword.fetch!(entry, :object_key)
    device = entry |> Keyword.get(:device_args, []) |> Keyword.get(:name)

    if is_binary(device) do
      with {:ok, %{properties: props}} <- Db.get_device_property(db, device, ["polled_attr"]) do
        polled = props |> Map.get("polled_attr", []) |> pairs()
        # One round-trip for every attribute's change thresholds, not one per attribute.
        thresholds = change_thresholds(db, device, Enum.map(polled, &elem(&1, 0)))

        Enum.map(polled, fn {name, period_ms} ->
          {abs_change, rel_change} = Map.get(thresholds, name, {nil, nil})

          %{
            object_key: object_key,
            type: :attribute,
            name: name,
            period_ms: period_ms,
            abs_change: abs_change,
            rel_change: rel_change
          }
        end)
      else
        _ -> []
      end
    else
      []
    end
  end

  # Fetch abs_change / rel_change for every polled attribute in a single
  # `DbGetDeviceAttributeProperty2` call, returning `%{attr => {abs, rel}}`.
  # cppTango stores each as `[neg, pos]`; we take the largest magnitude as the
  # symmetric threshold.
  defp change_thresholds(_db, _device, []), do: %{}

  defp change_thresholds(db, device, names) do
    case Db.get_device_attribute_property(db, device, names) do
      {:ok, %{attributes: attrs}} ->
        Map.new(names, fn name ->
          props = Map.get(attrs, name, %{})
          {name, {threshold(props["abs_change"]), threshold(props["rel_change"])}}
        end)

      {:error, _} ->
        %{}
    end
  end

  defp threshold(nil), do: nil

  defp threshold(values) when is_list(values) do
    values
    |> Enum.map(&parse_number/1)
    |> Enum.reject(&is_nil/1)
    |> Enum.map(&abs/1)
    |> case do
      [] -> nil
      nums -> Enum.max(nums)
    end
  end

  # [attr, period, attr, period, …] -> [{attr, period_ms_int}, …], dropping any
  # entry whose period is not a valid integer.
  defp pairs(list) do
    list
    |> Enum.chunk_every(2)
    |> Enum.flat_map(fn
      [name, period] ->
        case Integer.parse(String.trim(period)) do
          {ms, _} -> [{name, ms}]
          :error -> []
        end

      _ ->
        []
    end)
  end

  defp parse_number(s) when is_binary(s) do
    case Float.parse(String.trim(s)) do
      {f, _} -> f
      :error -> nil
    end
  end

  defp parse_number(_), do: nil

  defp db_opts(%{tango_host: host}) when is_binary(host), do: [tango_host: host]
  defp db_opts(_ctx), do: []
end
