# Step-B derivation: ic Device interface (oe_get_interface/0) -> language-neutral
# Tango operation/interface IR (JSON).
#
# Builds IR through Tango.IR.interface_from_module/1 (the single source of truth
# shared with the round-trip golden test), validates, and writes canonical JSON
# under ir/ as <Iface>.iface.ir.json.
#
# Run from tango_ex/ (so the Tango.IR.* modules are compiled):
#   scripts/mix.sh run ../scripts/gen_iface_ir.exs --all          # full ladder
#   scripts/mix.sh run ../scripts/gen_iface_ir.exs Device_5 ...   # specific ifaces

root = Path.expand("..", __DIR__)
gen_ebin = Path.join([root, "generated", "erl_corba"])
out_dir = Path.join(root, "ir")

true = Code.append_path(gen_ebin)
File.mkdir_p!(out_dir)

ifaces =
  case System.argv() do
    [] -> ["Device_5"]
    ["--all"] -> Tango.IR.interface_names(gen_ebin)
    names -> names
  end

IO.puts("emitting #{length(ifaces)} interface(s) -> #{Path.relative_to(out_dir, root)}/")

for iface <- ifaces do
  ir = Tango.IR.interface_from_module(iface)

  case Tango.IR.Validate.validate(ir) do
    :ok ->
      path = Path.join(out_dir, "#{iface}.iface.ir.json")
      File.write!(path, Tango.IR.Canonical.encode!(ir))
      IO.puts("ok  #{iface}  (#{length(ir["operations"])} ops introduced)")

    {:error, errs} ->
      IO.puts(:stderr, "FAIL #{iface}:")
      Enum.each(errs, &IO.puts(:stderr, "  #{&1}"))
      System.halt(1)
  end
end
