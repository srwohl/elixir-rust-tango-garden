# Step-0 derivation: ic CORBA TypeCode -> language-neutral Tango IR (JSON).
#
# Builds IR through Tango.IR.from_module/1 (the single source of truth shared
# with the round-trip golden test), validates the invariants, and writes
# canonical JSON under ir/.
#
# Run from tango_ex/ (so the Tango.IR.* modules are compiled):
#   scripts/mix.sh run ../scripts/gen_ir.exs --all              # full golden set
#   scripts/mix.sh run ../scripts/gen_ir.exs AttrValUnion ...   # specific types

root = Path.expand("..", __DIR__)
gen_ebin = Path.join([root, "generated", "erl_corba"])
out_dir = Path.join(root, "ir")

true = Code.append_path(gen_ebin)
File.mkdir_p!(out_dir)

types =
  case System.argv() do
    [] -> ["AttrValUnion"]
    ["--all"] -> Tango.IR.type_names(gen_ebin)
    names -> names
  end

IO.puts("emitting #{length(types)} type(s) -> #{Path.relative_to(out_dir, root)}/")

for type <- types do
  ir = Tango.IR.from_module(type)

  case Tango.IR.Validate.validate(ir) do
    :ok ->
      path = Path.join(out_dir, "#{type}.ir.json")
      File.write!(path, Tango.IR.Canonical.encode!(ir))
      IO.puts("ok  #{type}")

    {:error, errs} ->
      IO.puts(:stderr, "FAIL #{type}:")
      Enum.each(errs, &IO.puts(:stderr, "  #{&1}"))
      System.halt(1)
  end
end
