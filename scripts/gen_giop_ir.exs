# Emit the hand-authored GIOP 1.0 / IOP framing nodes as canonical IR JSON.
#
# Mirrors gen_ir.exs but the source is Tango.IR.Giop (GIOP.idl is frozen and
# tiny, so the nodes are authored directly rather than via a second ic compile).
# Writes under ir/giop/ so the type golden test (which scans ir/*.ir.json) does
# not pick them up — they are exercised by the GIOP differential test instead.
#
# Run from tango_ex/:
#   scripts/mix.sh run ../scripts/gen_giop_ir.exs

root = Path.expand("..", __DIR__)
out_dir = Path.join([root, "ir", "giop"])
File.mkdir_p!(out_dir)

IO.puts("emitting #{length(Tango.IR.Giop.names())} GIOP node(s) -> ir/giop/")

for name <- Tango.IR.Giop.names() do
  ir = Tango.IR.Giop.node(name)

  case Tango.IR.Validate.validate(ir) do
    :ok ->
      File.write!(Path.join(out_dir, "#{name}.ir.json"), Tango.IR.Canonical.encode!(ir))
      IO.puts("ok  #{name}")

    {:error, errs} ->
      IO.puts(:stderr, "FAIL #{name}:")
      Enum.each(errs, &IO.puts(:stderr, "  #{&1}"))
      System.halt(1)
  end
end
