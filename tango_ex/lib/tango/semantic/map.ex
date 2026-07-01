defmodule Tango.Semantic.Map do
  @moduledoc """
  The authored **semantic map** — the one hand-written artifact the unification
  hangs on (docs/13). It declares the small, finite facts the IDL typecodes cannot
  express: which versioned carrier structs are *one* canonical concept. From it the
  canonical model and the typed `lift`/`project` edges are generated.

  ## Authored vs derived

  A concept's authored spec is deliberately thin — a canonical name and the ordered
  list of carrier structs that unify into it (`canonical/2`). Everything else is
  *derived* mechanically from the IR goldens by `resolve/2`:

    * the canonical **field superset** — the union of the carriers' fields, ordered
      base-carrier-first then by first appearance (so accreted fields trail);
    * the **presence matrix** — per (field, carrier), the carrier's field name or
      `null` if absent. A field present in *every* carrier is canonical type `T`;
      absent in any is `optional` (`Option<T>` / "unresolved" downstream).

  `resolve/2` also enforces the first-cut invariant: a field shared by several
  carriers must have the *same* type in each. A type that changes across versions
  (e.g. `AttributeValue.value` goes `any → AttrValUnion`) raises here — it needs an
  authored `:via` transform, which is Iteration 2; the first cut excludes the
  carriers that would trigger it.

  The resolved map is emitted as language-neutral `semantic/*.map.json` (canonical
  JSON via `Tango.IR.Canonical`), so the codegen consumes one self-contained
  artifact and never re-reads the IR.
  """

  alias Tango.IR.VersionDeltas

  @schema_version "1"

  @doc """
  Author a canonical concept. Options:

    * `:carriers` (required) — the carrier structs (IR type names, in version
      order) that define the superset and resolve with `direct`/`absent` edges;
    * `:via` — `%{carrier => %{canonical_field => transform}}`: a carrier still in
      the superset, but the named field goes through a hand-written transform
      (`transforms.rs`) instead of a `direct` copy. For a field whose *type*
      differs across carriers (e.g. `value: any` vs `AttrValUnion`) this is how
      the legacy carrier joins without a type conflict;
    * `:custom` — `[carrier]`: a carrier whose whole `lift`/`project` is
      hand-written (a structural mismatch, e.g. base `AttributeValue`'s flat
      `dim_x`/`dim_y`). It is *excluded* from the superset (it conforms to it) and
      its transforms live in `transforms.rs`.

  Returns the thin authored spec; `resolve/2` turns it into the full map.
  """
  @spec canonical(String.t(), keyword()) :: map()
  def canonical(name, opts) when is_binary(name) and is_list(opts) do
    %{
      canonical: name,
      carriers: Keyword.fetch!(opts, :carriers),
      via: Keyword.get(opts, :via, %{}),
      custom: Keyword.get(opts, :custom, [])
    }
  end

  @doc "All authored concepts in the first cut."
  @spec all_specs() :: [map()]
  def all_specs do
    [Tango.Semantic.Attribute.spec(), Tango.Semantic.AttributeConfig.spec()]
  end

  @doc """
  Resolve an authored spec against the IR type goldens (`types` = `%{name => ir}`)
  into the full map: canonical name, carriers, and the resolved field list (each
  with its IR type node, `optional` flag, and presence matrix).
  """
  @spec resolve(map(), %{String.t() => map()}) :: map()
  def resolve(%{canonical: name, carriers: carriers} = spec, types) do
    via = Map.get(spec, :via, %{})
    custom = Map.get(spec, :custom, [])

    carrier_irs =
      Enum.map(carriers, fn c ->
        {c, Map.get(types, c) || raise("semantic map: unknown carrier #{c}")}
      end)

    fields =
      carrier_irs
      |> superset_order()
      |> Enum.map(&resolve_field(&1, carrier_irs, via))

    %{
      "schema_version" => @schema_version,
      "canonical" => name,
      "carriers" => carriers,
      "via" => via,
      "custom" => custom,
      "fields" => fields
    }
  end

  @doc "Resolve every authored concept against `types`, keyed by output filename."
  @spec resolve_all(%{String.t() => map()}) :: [{String.t(), map()}]
  def resolve_all(types) do
    Enum.map(all_specs(), fn spec ->
      map = resolve(spec, types)
      {file_name(map["canonical"]), map}
    end)
  end

  @doc "Canonical concept name -> emitted file basename (`Attribute` -> `attribute`)."
  def file_name(canonical), do: Macro.underscore(canonical)

  # Field order: base carrier's fields first, then each later carrier's new fields.
  defp superset_order(carrier_irs) do
    Enum.reduce(carrier_irs, [], fn {_c, ir}, acc ->
      names = Enum.map(ir["fields"] || [], & &1["name"])
      acc ++ Enum.reject(names, &(&1 in acc))
    end)
  end

  defp resolve_field(fname, carrier_irs, via) do
    present =
      for {c, ir} <- carrier_irs,
          f = Enum.find(ir["fields"] || [], &(&1["name"] == fname)),
          f != nil,
          do: {c, f["type"]}

    # The canonical type is sourced from the carriers that carry the field
    # *directly* (a `:via` carrier's type differs by design — the transform
    # bridges it). Any non-`:via` carrier whose type diverges is a real conflict.
    direct = for {c, t} <- present, not via?(via, c, fname), do: t
    labels = direct |> Enum.map(&VersionDeltas.type_label/1) |> Enum.uniq()

    cond do
      direct == [] ->
        raise "canonical field #{fname}: every carrier maps it via a transform — " <>
                "no direct carrier to source the canonical type from"

      length(labels) > 1 ->
        raise "canonical field #{fname}: conflicting carrier types #{inspect(labels)} — " <>
                "declare a :via transform for the diverging carrier"

      true ->
        :ok
    end

    present_carriers = Enum.map(present, fn {c, _} -> c end)

    presence =
      Map.new(carrier_irs, fn {c, _ir} ->
        {c, if(c in present_carriers, do: fname, else: nil)}
      end)

    %{
      "name" => fname,
      "type" => hd(direct),
      "optional" => length(present_carriers) < length(carrier_irs),
      "presence" => presence
    }
  end

  defp via?(via, carrier, field), do: get_in(via, [carrier, field]) != nil
end
