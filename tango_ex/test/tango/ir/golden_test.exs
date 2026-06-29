defmodule Tango.IR.GoldenTest do
  @moduledoc """
  W0 round-trip golden test for the language-neutral IR.

  For every committed `ir/*.ir.json`, recompute the IR from the `ic` typecode and
  assert it re-encodes byte-identical to the golden. Type goldens (`<T>.ir.json`)
  go through `Tango.IR.from_module/1`; interface goldens (`<I>.iface.ir.json`)
  through `Tango.IR.interface_from_module/1`. This pins emitter *determinism*
  (canonicalization is stable) and acts as a *regression net* (any walker change
  that shifts a locked golden's bytes fails here). It does NOT prove correctness
  vs cppTango — that is the W1 capture corpus.

  Regenerate goldens intentionally with:
    `scripts/mix.sh run ../scripts/gen_ir.exs --all`        # types
    `scripts/mix.sh run ../scripts/gen_iface_ir.exs --all`  # interfaces
  """
  use ExUnit.Case, async: true

  # repo-root ir/ — anchored to this file so cwd doesn't matter.
  @ir_dir Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "ir"]))

  goldens = Path.wildcard(Path.join(@ir_dir, "*.ir.json"))

  test "golden corpus is non-empty" do
    assert unquote(length(goldens)) > 0,
           "no ir/*.ir.json goldens found — run scripts/gen_ir.exs --all"
  end

  for path <- goldens do
    iface? = String.ends_with?(path, ".iface.ir.json")

    name =
      if iface?,
        do: Path.basename(path, ".iface.ir.json"),
        else: Path.basename(path, ".ir.json")

    test "IR golden stable + valid: #{Path.basename(path)}" do
      ir =
        if unquote(iface?),
          do: Tango.IR.interface_from_module(unquote(name)),
          else: Tango.IR.from_module(unquote(name))

      assert Tango.IR.Validate.validate(ir) == :ok

      assert Tango.IR.Canonical.encode!(ir) == File.read!(unquote(path)),
             "#{unquote(Path.basename(path))} IR drifted from its committed golden — " <>
               "if intentional, regenerate via scripts/gen_ir.exs / gen_iface_ir.exs --all"
    end
  end
end
