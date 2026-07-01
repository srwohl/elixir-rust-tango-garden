# Emit the resolved semantic maps (semantic/*.map.json) from the authored concepts
# (Tango.Semantic.*) resolved against the committed type IR.
#
# The authored spec is thin (canonical name + carrier list); the field superset,
# presence matrix, and optional flags are derived from ir/*.ir.json. The emitted
# JSON is the language-neutral, self-contained artifact the codegen consumes.
#
# Run from tango_ex/:  scripts/mix.sh run ../scripts/gen_semantic.exs

root = Path.expand("..", __DIR__)
out_dir = Path.join(root, "semantic")
File.mkdir_p!(out_dir)

types =
  Path.wildcard(Path.join([root, "ir", "*.ir.json"]))
  |> Enum.reject(&String.ends_with?(&1, ".iface.ir.json"))
  |> Map.new(fn path ->
    {Path.basename(path, ".ir.json"), Jason.decode!(File.read!(path))}
  end)

resolved = Tango.Semantic.Map.resolve_all(types)

for {file, map} <- resolved do
  path = Path.join(out_dir, "#{file}.map.json")
  File.write!(path, Tango.IR.Canonical.encode!(map))
end

IO.puts("""
emitted #{length(resolved)} semantic/*.map.json
#{Enum.map_join(resolved, "\n", fn {file, map} -> "  #{file}: #{map["canonical"]} over #{inspect(map["carriers"])}, #{length(map["fields"])} fields (#{Enum.count(map["fields"], & &1["optional"])} optional)" end)}
""")
