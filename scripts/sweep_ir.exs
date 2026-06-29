# Gap-finder sweep: walk EVERY ic typecode that exports tc/0 and report any
# TypeCode node kinds the walker doesn't model yet (surface as "unknown") plus
# any IR validation failures. Does not write ir/ files — this is reconnaissance
# to flush walker gaps before we lock goldens.
#
#   scripts/mix.sh run ../scripts/sweep_ir.exs

root = Path.expand("..", __DIR__)
gen_ebin = Path.join([root, "generated", "erl_corba"])
true = Code.append_path(gen_ebin)

# Recursively collect every {path, raw} for nodes tagged "unknown".
defmodule Sweep do
  def unknowns(node, path \\ "$", acc \\ [])

  def unknowns(%{"kind" => "unknown", "raw" => raw}, path, acc),
    do: [{path, raw} | acc]

  def unknowns(%{} = m, path, acc) do
    Enum.reduce(m, acc, fn {k, v}, a -> unknowns(v, "#{path}.#{k}", a) end)
  end

  def unknowns(list, path, acc) when is_list(list) do
    list
    |> Enum.with_index()
    |> Enum.reduce(acc, fn {v, i}, a -> unknowns(v, "#{path}[#{i}]", a) end)
  end

  def unknowns(_other, _path, acc), do: acc
end

modules =
  gen_ebin
  |> File.ls!()
  |> Enum.filter(&String.match?(&1, ~r/^Tango_.*\.beam$/))
  |> Enum.map(&String.replace_suffix(&1, ".beam", ""))
  |> Enum.sort()

{walked, no_tc, unknown_kinds, invalid} =
  Enum.reduce(modules, {0, [], %{}, []}, fn modname, {w, ntc, uk, inv} ->
    mod = String.to_atom(modname)
    _ = Code.ensure_loaded(mod)

    if function_exported?(mod, :tc, 0) do
      try do
        ir = mod.tc() |> Tango.IR.TypeCode.walk()

        uk =
          case Sweep.unknowns(ir) do
            [] -> uk
            us -> Enum.reduce(us, uk, fn {_p, raw}, m -> Map.update(m, raw, 1, &(&1 + 1)) end)
          end

        inv =
          case Tango.IR.Validate.validate(ir) do
            :ok -> inv
            {:error, errs} -> [{modname, errs} | inv]
          end

        {w + 1, ntc, uk, inv}
      rescue
        e -> {w + 1, ntc, uk, [{modname, ["CRASH: " <> Exception.message(e)]} | inv]}
      end
    else
      {w, [modname | ntc], uk, inv}
    end
  end)

IO.puts("\n=== IR walker sweep ===")
IO.puts("modules scanned : #{length(modules)}")
IO.puts("walked (tc/0)   : #{walked}")
IO.puts("no tc/0         : #{length(no_tc)}")

IO.puts("\n--- unmodelled TypeCode node kinds (walker gaps) ---")
if unknown_kinds == %{} do
  IO.puts("none ✓  every node kind across the full type set is modelled")
else
  unknown_kinds
  |> Enum.sort_by(fn {_raw, n} -> -n end)
  |> Enum.each(fn {raw, n} -> IO.puts("  #{n}x  #{raw}") end)
end

IO.puts("\n--- validation failures ---")
if invalid == [] do
  IO.puts("none ✓  all walked types pass the IR lock")
else
  Enum.each(invalid, fn {m, errs} ->
    IO.puts("  #{m}:")
    Enum.each(errs, &IO.puts("    #{&1}"))
  end)
end
