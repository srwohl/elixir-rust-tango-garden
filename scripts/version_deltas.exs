# Emit the mechanical version-delta analysis (docs/14) from the committed IR.
#
# Operation families (which ops are one logical op) + carrier evolution (how each
# payload struct's fields changed across versions) — the derived input the
# authored semantic map (docs/13, the unification) is written from.
#
# Run from tango_ex/:  scripts/mix.sh run ../scripts/version_deltas.exs

root = Path.expand("..", __DIR__)

interfaces =
  Path.wildcard(Path.join([root, "ir", "*.iface.ir.json"]))
  |> Enum.map(fn path ->
    {Path.basename(path, ".iface.ir.json"), Jason.decode!(File.read!(path))}
  end)

types =
  Path.wildcard(Path.join([root, "ir", "*.ir.json"]))
  |> Enum.reject(&String.ends_with?(&1, ".iface.ir.json"))
  |> Map.new(fn path ->
    {Path.basename(path, ".ir.json"), Jason.decode!(File.read!(path))}
  end)

source =
  Tango.IR.VersionDeltas.analyze(interfaces, types)
  |> Tango.IR.VersionDeltas.render()

out = Path.join([root, "docs", "14-version-deltas.md"])
File.write!(out, source)

analysis = Tango.IR.VersionDeltas.analyze(interfaces, types)

IO.puts("""
emitted docs/14-version-deltas.md
  operation families: #{length(analysis.operation_families)} (#{Enum.count(analysis.operation_families, &(length(&1.versions) > 1))} multi-version)
  evolved carriers:   #{length(analysis.carrier_families)}
""")
