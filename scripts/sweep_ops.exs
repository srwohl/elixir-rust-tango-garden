# Gap-finder sweep for the OPERATION layer (IR step B). For every Tango Device
# interface, oe_get_interface/0 returns each operation's inheritance-flattened
# signature typecode {ReturnTC, [ArgTC...], [ExcTC...]}. We walk all three
# components through the existing type walker and report:
#   - any unmodelled node kinds (walker gaps), and
#   - the distinct primitive names operations introduce that the type-only
#     sweep never saw (tk_void on ping/setters, attribute-accessor returns, ...).
# Reconnaissance only; writes no ir/ files.
#
#   scripts/mix.sh run ../scripts/sweep_ops.exs

root = Path.expand("..", __DIR__)
gen_ebin = Path.join([root, "generated", "erl_corba"])
true = Code.append_path(gen_ebin)

defmodule OpSweep do
  # collect {path, raw} for unknown nodes, and the set of primitive names
  def scan(node, path \\ "$", acc \\ {[], MapSet.new()})

  def scan(%{"kind" => "unknown", "raw" => raw}, path, {u, p}),
    do: {[{path, raw} | u], p}

  def scan(%{"kind" => "primitive", "name" => name}, _path, {u, p}),
    do: {u, MapSet.put(p, name)}

  def scan(%{} = m, path, acc),
    do: Enum.reduce(m, acc, fn {k, v}, a -> scan(v, "#{path}.#{k}", a) end)

  def scan(list, path, acc) when is_list(list) do
    list
    |> Enum.with_index()
    |> Enum.reduce(acc, fn {v, i}, a -> scan(v, "#{path}[#{i}]", a) end)
  end

  def scan(_other, _path, acc), do: acc

  # walk an operation signature tuple into a list of IR nodes (ret + args + excs)
  def walk_op({ret, args, excs}) when is_list(args) and is_list(excs) do
    [Tango.IR.TypeCode.walk(ret)] ++
      Enum.map(args, &Tango.IR.TypeCode.walk/1) ++
      Enum.map(excs, &Tango.IR.TypeCode.walk/1)
  end
end

iface_mods =
  gen_ebin
  |> File.ls!()
  |> Enum.filter(&String.match?(&1, ~r/^Tango_Device(_\d+)?\.beam$/))
  |> Enum.map(&String.replace_suffix(&1, ".beam", ""))
  |> Enum.sort()

{total_ops, unknowns, prims, badshape} =
  Enum.reduce(iface_mods, {0, [], MapSet.new(), []}, fn modname, {n, u, p, bad} ->
    mod = String.to_atom(modname)
    _ = Code.ensure_loaded(mod)
    ops = mod.oe_get_interface()

    Enum.reduce(ops, {n, u, p, bad}, fn {opname, optc}, {n2, u2, p2, bad2} ->
      case optc do
        {_ret, args, excs} when is_list(args) and is_list(excs) ->
          nodes = OpSweep.walk_op(optc)

          {us, ps} =
            Enum.reduce(nodes, {[], MapSet.new()}, fn node, acc ->
              OpSweep.scan(node, "$", acc)
            end)

          u2 = Enum.reduce(us, u2, fn {pth, raw}, a -> [{modname, opname, pth, raw} | a] end)
          {n2 + 1, u2, MapSet.union(p2, ps), bad2}

        other ->
          {n2 + 1, u2, p2, [{modname, opname, inspect(other)} | bad2]}
      end
    end)
  end)

IO.puts("\n=== IR operation sweep ===")
IO.puts("interfaces scanned : #{length(iface_mods)}  (#{Enum.join(iface_mods, ", ")})")
IO.puts("operations walked  : #{total_ops}")

IO.puts("\n--- unexpected operation-TC shapes ---")
if badshape == [] do
  IO.puts("none ✓  every op is the expected {ReturnTC, [ArgTC], [ExcTC]} tuple")
else
  Enum.each(badshape, fn {m, op, raw} -> IO.puts("  #{m}.#{op}: #{raw}") end)
end

IO.puts("\n--- unmodelled node kinds in operation signatures (walker gaps) ---")
if unknowns == [] do
  IO.puts("none ✓  the type walker covers every node kind operations use")
else
  Enum.each(unknowns, fn {m, op, pth, raw} -> IO.puts("  #{m}.#{op} #{pth}: #{raw}") end)
end

IO.puts("\n--- distinct primitive names seen in operation signatures ---")
prims |> Enum.sort() |> Enum.each(&IO.puts("  #{&1}"))
