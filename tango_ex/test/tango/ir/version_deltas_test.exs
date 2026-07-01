defmodule Tango.IR.VersionDeltasTest do
  @moduledoc """
  Pins the mechanical version-delta analysis (`Tango.IR.VersionDeltas`).

  The `docs/14` report is *idempotent*: re-rendering it from the committed `ir/`
  tree must reproduce the file byte-identically (same contract the IR goldens
  hold). Plus a few spot checks on the analysis itself, so the load-bearing
  facts the semantic map will be authored against can't silently drift.

  Regenerate intentionally with:
    `scripts/mix.sh run ../scripts/version_deltas.exs`
  """
  use ExUnit.Case, async: true

  alias Tango.IR.VersionDeltas

  @ir_dir Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "ir"]))
  @doc_path Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "docs", "14-version-deltas.md"]))

  defp interfaces do
    Path.wildcard(Path.join(@ir_dir, "*.iface.ir.json"))
    |> Enum.map(fn p -> {Path.basename(p, ".iface.ir.json"), Jason.decode!(File.read!(p))} end)
  end

  defp types do
    Path.wildcard(Path.join(@ir_dir, "*.ir.json"))
    |> Enum.reject(&String.ends_with?(&1, ".iface.ir.json"))
    |> Map.new(fn p -> {Path.basename(p, ".ir.json"), Jason.decode!(File.read!(p))} end)
  end

  defp analysis, do: VersionDeltas.analyze(interfaces(), types())

  test "docs/14 is the committed render of the current IR (idempotent)" do
    rendered = VersionDeltas.render(analysis())

    assert rendered == File.read!(@doc_path),
           "docs/14-version-deltas.md is stale — run scripts/version_deltas.exs"
  end

  test "read_attributes is one family across all 5 Device versions" do
    fam = Enum.find(analysis().operation_families, &(&1.stem == "read_attributes"))
    assert Enum.map(fam.versions, & &1.name) == ~w(
             read_attributes read_attributes_2 read_attributes_3
             read_attributes_4 read_attributes_5
           )
  end

  test "AttributeValue carrier deltas are the typed projection edges" do
    av = Enum.find(analysis().carrier_families, &(&1.stem == "AttributeValue"))
    by = Map.new(av.deltas, &{{&1.from, &1.to}, &1})

    # _3 -> _4: value goes dynamic any -> the closed AttrValUnion, +data_format.
    d34 = by[{"AttributeValue_3", "AttributeValue_4"}]
    assert {"value", "any", "AttrValUnion"} in d34.changed
    assert {"data_format", "AttrDataFormat"} in d34.added

    # _4 -> _5: the lone added data_type — the canonical 'lift_4 cannot invent it'
    # case the projection must resolve, not default.
    d45 = by[{"AttributeValue_4", "AttributeValue_5"}]
    assert d45.added == [{"data_type", "long"}]
    assert d45.removed == [] and d45.changed == []
  end

  test "single-version ops are not treated as families" do
    fam = Enum.find(analysis().operation_families, &(&1.stem == "ping"))
    assert length(fam.versions) == 1
  end
end
