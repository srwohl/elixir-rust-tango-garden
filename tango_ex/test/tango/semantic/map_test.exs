defmodule Tango.Semantic.MapTest do
  @moduledoc """
  Pins the authored semantic map (`Tango.Semantic.Map`).

  Three contracts:
    * **idempotent** — re-resolving each authored concept against the committed IR
      reproduces `semantic/*.map.json` byte-identically (same lock the IR goldens
      and docs/14 hold);
    * **consistent with the mechanical deltas** — the resolved field superset and
      the `optional` set agree with what `Tango.IR.VersionDeltas` derives from the
      carriers, so the authored map cannot drift from the IR;
    * **spot checks** on the load-bearing facts (the `Attribute` lossy edge).

  Regenerate intentionally with:
    `scripts/mix.sh run ../scripts/gen_semantic.exs`
  """
  use ExUnit.Case, async: true

  alias Tango.Semantic.Map, as: SMap

  @ir_dir Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "ir"]))
  @sem_dir Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "semantic"]))

  defp types do
    Path.wildcard(Path.join(@ir_dir, "*.ir.json"))
    |> Enum.reject(&String.ends_with?(&1, ".iface.ir.json"))
    |> Map.new(fn p -> {Path.basename(p, ".ir.json"), Jason.decode!(File.read!(p))} end)
  end

  test "every semantic/*.map.json is the committed render of the current IR (idempotent)" do
    for {file, map} <- SMap.resolve_all(types()) do
      path = Path.join(@sem_dir, "#{file}.map.json")

      assert Tango.IR.Canonical.encode!(map) == File.read!(path),
             "semantic/#{file}.map.json is stale — run scripts/gen_semantic.exs"
    end
  end

  test "the resolved superset is exactly the union of the carriers' fields" do
    ts = types()

    for spec <- SMap.all_specs() do
      map = SMap.resolve(spec, ts)

      union =
        spec.carriers
        |> Enum.flat_map(fn c -> Enum.map(ts[c]["fields"], & &1["name"]) end)
        |> Enum.uniq()
        |> Enum.sort()

      resolved = map["fields"] |> Enum.map(& &1["name"]) |> Enum.sort()
      assert resolved == union
    end
  end

  test "a field is optional iff some carrier lacks it" do
    ts = types()

    for spec <- SMap.all_specs() do
      map = SMap.resolve(spec, ts)
      n = length(spec.carriers)

      for f <- map["fields"] do
        present = Enum.count(f["presence"], fn {_c, v} -> v != nil end)
        assert f["optional"] == (present < n), "#{map["canonical"]}.#{f["name"]} optional mismatch"
      end
    end
  end

  test "Attribute: data_format/data_type are the lossy edges; value goes via, base is custom" do
    map = SMap.resolve(Tango.Semantic.Attribute.spec(), types())

    optional = for(f <- map["fields"], f["optional"], do: f["name"]) |> Enum.sort()
    assert optional == ["data_format", "data_type"]

    # data_type only in _5; absent in the older carriers -> the marquee lossy edge.
    dt = Enum.find(map["fields"], &(&1["name"] == "data_type"))
    assert dt["presence"]["AttributeValue_5"] == "data_type"
    assert dt["presence"]["AttributeValue_3"] == nil
    assert dt["presence"]["AttributeValue_4"] == nil

    # value is present in every carrier (non-optional) but transformed on _3, and
    # the base carrier is fully hand-written (custom, excluded from the superset).
    value = Enum.find(map["fields"], &(&1["name"] == "value"))
    refute value["optional"]
    assert map["via"] == %{"AttributeValue_3" => %{"value" => "attr_value"}}
    assert map["custom"] == ["AttributeValue"]
    refute "AttributeValue" in map["carriers"]
  end

  test "AttributeConfig: the accreted/removed fields are the optional set" do
    map = SMap.resolve(Tango.Semantic.AttributeConfig.spec(), types())
    optional = for(f <- map["fields"], f["optional"], do: f["name"]) |> Enum.sort()

    assert optional ==
             Enum.sort(~w(
               att_alarm enum_labels event_prop level max_alarm mem_init
               memorized min_alarm root_attr_name sys_extensions
             ))
  end
end
