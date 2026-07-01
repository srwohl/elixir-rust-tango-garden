defmodule Tango.IR.VersionDeltas do
  @moduledoc """
  Mechanical version-delta analysis over the committed IR — the *derived input*
  the authored semantic map (docs/13 step 3, the unification) is written from.

  Tango's wire protocol is a ladder of versioned operations and payload carriers
  (`read_attributes` … `read_attributes_5`; `AttributeValue` … `_5`). The
  canonical/projection model needs two facts about that ladder, and both are
  *derivable* — no decision, so they belong here, not in the hand-authored map:

    * **operation families** — which ops are versions of one logical operation,
      grouped by name stem (the trailing `_<N>` stripped). Implement the family
      once at the canonical layer; project to each version.
    * **carrier evolution** — how each named payload struct changed across
      versions: the per-field added / removed / type-changed delta between
      consecutive versions. Every such delta is one explicit, typed edge the
      projection has to bridge (and the lossy ones — a field a newer version has
      that an older one cannot supply — become visible here, never silently
      defaulted).

  This module only *reports* the deltas. It deliberately makes none of the
  authored choices (the canonical superset, where each field maps, the lossy
  rules); it lays them out so those choices are made against facts.

  `analyze/2` is pure over decoded IR (`interfaces` = `[{name, iface_ir}]`,
  `types` = `%{name => type_ir}`); `render/1` turns the result into the markdown
  committed at `docs/14-version-deltas.md`. `scripts/version_deltas.exs` wires the
  two to the `ir/` tree.
  """

  @doc "Full analysis: operation families + evolved carrier families."
  @spec analyze([{String.t(), map()}], %{String.t() => map()}) :: %{
          operation_families: [map()],
          carrier_families: [map()]
        }
  def analyze(interfaces, types) do
    %{
      operation_families: operation_families(interfaces),
      carrier_families: carrier_families(types)
    }
  end

  # ---- operation families ------------------------------------------------
  @doc false
  def operation_families(interfaces) do
    depth = interface_depths(interfaces)

    ops =
      for {name, iface} <- interfaces, op <- iface["operations"] || [] do
        %{
          stem: stem(op["name"]),
          name: op["name"],
          iface: name,
          depth: Map.fetch!(depth, name),
          args: Enum.map(op["in_args"] || [], &type_label/1),
          return: type_label(op["return"])
        }
      end

    ops
    |> Enum.group_by(& &1.stem)
    |> Enum.map(fn {stem, ops} ->
      %{stem: stem, versions: Enum.sort_by(ops, & &1.depth)}
    end)
    |> Enum.sort_by(& &1.stem)
  end

  # depth of each interface in the inherits chain (base Device = 0).
  defp interface_depths(interfaces) do
    by_name = Map.new(interfaces)
    Map.new(interfaces, fn {name, _} -> {name, depth_of(name, by_name)} end)
  end

  defp depth_of(name, by_name) do
    case by_name[name]["inherits"] do
      nil -> 0
      parent -> 1 + depth_of(parent, by_name)
    end
  end

  # ---- carrier (payload struct) families ---------------------------------
  @doc false
  def carrier_families(types) do
    structs =
      for {name, %{"kind" => k} = ir} <- types, k in ~w(struct exception), do: {name, ir}

    structs
    |> Enum.group_by(fn {name, _} -> stem(name) end)
    |> Enum.map(fn {stem, members} ->
      chain =
        members
        |> Enum.map(fn {name, ir} ->
          %{
            name: name,
            version: version_of(name),
            fields: Enum.map(ir["fields"] || [], fn f -> {f["name"], type_label(f["type"])} end)
          }
        end)
        |> Enum.sort_by(& &1.version)

      %{stem: stem, chain: chain, deltas: deltas(chain)}
    end)
    # Only carriers that actually evolved have anything to author against.
    |> Enum.filter(&(length(&1.chain) > 1))
    |> Enum.sort_by(& &1.stem)
  end

  # Consecutive field-set diffs along a version chain.
  defp deltas(chain) do
    chain
    |> Enum.chunk_every(2, 1, :discard)
    |> Enum.map(fn [a, b] ->
      af = Map.new(a.fields)
      bf = Map.new(b.fields)
      an = Enum.map(a.fields, &elem(&1, 0))
      bn = Enum.map(b.fields, &elem(&1, 0))

      %{
        from: a.name,
        to: b.name,
        added: for(n <- bn, n not in an, do: {n, bf[n]}),
        removed: for(n <- an, n not in bn, do: {n, af[n]}),
        changed: for(n <- bn, n in an, af[n] != bf[n], do: {n, af[n], bf[n]})
      }
    end)
  end

  # ---- shared helpers ----------------------------------------------------
  # Family key: the op/type name with a trailing version suffix removed.
  defp stem(name), do: Regex.replace(~r/_\d+$/, name, "")

  # Version ordinal from a name's `_<N>` suffix; the unsuffixed base op is v1.
  defp version_of(name) do
    case Regex.run(~r/_(\d+)$/, name) do
      [_, n] -> String.to_integer(n)
      nil -> 1
    end
  end

  @doc "A short, stable label for an IR type node (used in the tables)."
  def type_label(%{"kind" => "primitive", "name" => n}), do: n
  def type_label(%{"kind" => k}) when k in ~w(string wstring), do: k
  def type_label(%{"kind" => "sequence", "element" => e}), do: "seq<#{type_label(e)}>"
  def type_label(%{"kind" => "array", "element" => e, "length" => l}), do: "#{type_label(e)}[#{l}]"
  def type_label(%{"kind" => "alias", "name" => n}) when is_binary(n), do: n
  def type_label(%{"kind" => "alias", "aliased" => a}), do: type_label(a)
  def type_label(%{"name" => n}) when is_binary(n), do: n
  def type_label(%{"kind" => k}), do: k

  # ---- markdown rendering ------------------------------------------------
  @doc "Render an `analyze/2` result to the docs/14 markdown."
  @spec render(map()) :: String.t()
  def render(%{operation_families: ops, carrier_families: carriers}) do
    {multi, singletons} = Enum.split_with(ops, &(length(&1.versions) > 1))

    [
      header(),
      "## Operation families\n",
      "Ops that are versions of one logical operation (grouped by name stem). A\n" <>
        "device implements the family once at the canonical layer; the generated\n" <>
        "adapters project it to every row below.\n",
      Enum.map_join(multi, "\n", &op_family_block/1),
      "\n### Singletons\n",
      "One version only — no projection, the canonical op *is* the wire op:\n",
      singletons_block(singletons),
      "\n## Carrier evolution\n",
      "Named payload structs that changed across versions. Each consecutive delta\n" <>
        "is one explicit, typed edge the projection must bridge; an `added` field a\n" <>
        "newer carrier has is exactly where a lift from an older version is lossy and\n" <>
        "must be resolved (from config or marked unresolved), never silent-defaulted.\n",
      Enum.map_join(carriers, "\n", &carrier_block/1)
    ]
    |> Enum.join("\n")
    |> String.trim_trailing()
    |> Kernel.<>("\n")
  end

  defp header do
    """
    # Version deltas (mechanical analysis)

    > Generated by `scripts/version_deltas.exs` (`Tango.IR.VersionDeltas`) from the
    > committed `ir/` tree — do not edit by hand; regenerate.

    This is the *derived input* the authored semantic map (docs/13, the unification)
    is written from: the two facts about Tango's version ladder that are mechanical
    (so they live here, not in the hand-authored map) — which ops are one logical
    operation, and how each payload carrier's fields changed across versions.
    """
  end

  defp op_family_block(%{stem: stem, versions: versions}) do
    rows =
      Enum.map_join(versions, "\n", fn v ->
        args = if v.args == [], do: "—", else: Enum.join(v.args, ", ")
        "| #{v.iface} | `#{v.name}` | #{args} | #{v.return} |"
      end)

    """
    ### #{stem} — #{length(versions)} versions

    | interface | op | args | returns |
    | --- | --- | --- | --- |
    #{rows}
    """
  end

  defp singletons_block([]), do: "_none_\n"

  defp singletons_block(singletons) do
    Enum.map_join(singletons, "\n", fn %{versions: [v]} ->
      "- `#{v.name}`(#{Enum.join(v.args, ", ")}) → #{v.return}  _(#{v.iface})_"
    end) <> "\n"
  end

  defp carrier_block(%{stem: stem, chain: chain, deltas: deltas}) do
    arrow = chain |> Enum.map(& &1.name) |> Enum.join(" → ")
    latest = List.last(chain)

    delta_lines =
      Enum.map_join(deltas, "\n", fn d ->
        parts =
          [
            fmt_changed(d.changed),
            fmt_pairs("removed", d.removed),
            fmt_pairs("added", d.added)
          ]
          |> Enum.reject(&(&1 == nil))

        body = if parts == [], do: "(no field change)", else: Enum.join(parts, " · ")
        "- **#{d.from} → #{d.to}**: #{body}"
      end)

    latest_fields =
      Enum.map_join(latest.fields, ", ", fn {n, t} -> "#{n}:#{t}" end)

    """
    ### #{stem} — #{length(chain)} versions: #{arrow}

    #{delta_lines}

    Latest (`#{latest.name}`): #{latest_fields}
    """
  end

  defp fmt_pairs(_label, []), do: nil

  defp fmt_pairs(label, pairs),
    do: label <> " " <> Enum.map_join(pairs, ", ", fn {n, t} -> "#{n}:#{t}" end)

  defp fmt_changed([]), do: nil

  defp fmt_changed(changed),
    do: "changed " <> Enum.map_join(changed, ", ", fn {n, a, b} -> "#{n} (#{a} → #{b})" end)
end
