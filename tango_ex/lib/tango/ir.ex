defmodule Tango.IR do
  @moduledoc """
  Entry points for building the language-neutral Tango IR from the `ic`-generated
  CORBA TypeCodes in `generated/erl_corba/`.

  `from_module/1` is the single source of truth for an IR document — both the
  `scripts/gen_ir.exs` emitter and the round-trip golden test build IR through
  here, so the committed `ir/*.ir.json` goldens cannot drift from what the test
  recomputes. The envelope fields (`ir_version`, `version`, `source`) are added
  here, not in the script.

  Callers must have the typecode `.beam`s on the code path, e.g.
  `Code.append_path("…/generated/erl_corba")`.
  """

  @ir_version "0"

  @doc """
  Build the IR document for a Tango type name (e.g. `"AttrValUnion"`).

  Walks `Tango_<type>.tc/0` into the neutral type schema and adds the IR
  envelope. `version` is the enrichment seam for accreted facts (version
  dispatch) the IDL cannot express; it is `nil` until a profile fills it.
  """
  @spec from_module(String.t()) :: map()
  def from_module(type) when is_binary(type) do
    mod = String.to_atom("Tango_#{type}")

    mod.tc()
    |> Tango.IR.TypeCode.walk()
    |> Map.merge(%{
      "ir_version" => @ir_version,
      "version" => nil,
      "source" => %{"from" => "ic-typecode", "module" => "Tango_#{type}"}
    })
  end

  @doc """
  Build the interface IR document for a Tango Device interface (e.g. `"Device_5"`).

  Walks `Tango_<iface>`'s `oe_get_interface/0` operation surface into the neutral
  operation/interface schema (see `Tango.IR.Interface`) and adds the same IR
  envelope as `from_module/1`.
  """
  @spec interface_from_module(String.t()) :: map()
  def interface_from_module(iface) when is_binary(iface) do
    mod = String.to_atom("Tango_#{iface}")

    mod
    |> Tango.IR.Interface.walk()
    |> Map.merge(%{
      "ir_version" => @ir_version,
      "version" => nil,
      "source" => %{"from" => "ic-interface", "module" => "Tango_#{iface}"}
    })
  end

  @doc """
  All Tango interface names (`oe_get_interface/0` exporters) in the given `ic`
  output dir — the Device ladder. Returns bare names (`Tango_` stripped), sorted.
  """
  @spec interface_names(Path.t()) :: [String.t()]
  def interface_names(gen_ebin) do
    _ = Code.append_path(gen_ebin)

    gen_ebin
    |> File.ls!()
    |> Enum.filter(&String.match?(&1, ~r/^Tango_.*\.beam$/))
    |> Enum.map(&String.replace_suffix(&1, ".beam", ""))
    |> Enum.filter(fn modname ->
      mod = String.to_atom(modname)
      Code.ensure_loaded?(mod) and function_exported?(mod, :oe_get_interface, 0)
    end)
    |> Enum.map(&String.replace_prefix(&1, "Tango_", ""))
    |> Enum.sort()
  end

  @doc """
  All Tango type names with a TypeCode (`tc/0`) in the given `ic` output dir.

  This is the canonical golden set: every named IDL type the walker can derive.
  Returns bare type names (the `Tango_` prefix stripped), sorted.
  """
  @spec type_names(Path.t()) :: [String.t()]
  def type_names(gen_ebin) do
    _ = Code.append_path(gen_ebin)

    gen_ebin
    |> File.ls!()
    |> Enum.filter(&String.match?(&1, ~r/^Tango_.*\.beam$/))
    |> Enum.map(&String.replace_suffix(&1, ".beam", ""))
    |> Enum.filter(fn modname ->
      mod = String.to_atom(modname)
      Code.ensure_loaded?(mod) and function_exported?(mod, :tc, 0)
    end)
    |> Enum.map(&String.replace_prefix(&1, "Tango_", ""))
    |> Enum.sort()
  end
end
