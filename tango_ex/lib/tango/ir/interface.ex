defmodule Tango.IR.Interface do
  @moduledoc """
  Walk an `ic`-generated Tango Device interface into the language-neutral IR
  operation/interface layer (IR step B).

  Where `Tango.IR.TypeCode` covers IDL layer-2 (the *type* schema), this module
  covers the *operation* surface: the request/reply signatures a client invokes
  and a server dispatches, plus the accreted **version-dispatch** fact the IDL
  expresses as interface inheritance (`Device_3..Device_7`).

  Everything is derived from the same `ic` stub that emits the typecodes:

    * `mod.typeID()`            -> the interface repo_id
    * `mod.oe_get_interface()`  -> `[{op_name, {ReturnTC, [InTC], [OutTC]}}]`,
                                   the inheritance-flattened operation set. NB the
                                   third element is the **out-parameter** list (ic
                                   convention `{Return, In-params, Out-params}`),
                                   *not* exceptions — it is empty for every Tango
                                   op because Tango uses return values. The
                                   `raises(DevFailed)` declaration is NOT carried
                                   by the ic typecode; that accreted fact is left
                                   to the enrichment seam, never fabricated here.
    * `parent.oe_tc(op)`        -> `:undefined` unless the parent also defines
                                   `op`; this is the signal for which operations
                                   are *introduced* by this interface vs inherited

  Each operation's Return / In / Out typecodes are walked by the existing
  `Tango.IR.TypeCode.walk/1` — operations introduce no new node kinds (verified
  by `scripts/sweep_ops.exs`); they only add `void` returns and CORBA `any`
  argin/argout on `command_inout`.

  The document is **normalized**: each interface lists only the operations it
  introduces and points at its parent via `inherits` (by interface name, the
  same resolve-by-id convention as `recursive_ref`). A consumer reconstructs the
  full callable surface of `Device_5` by unioning it with its `inherits` chain.
  """

  # The Tango Device interface ladder is linear: Device < Device_2 < ... < Device_7.
  # Parent is derived structurally from the module name; the containment of each
  # parent's operation set in its child's is asserted by scripts/sweep_ops.exs.
  @spec parent_module(atom()) :: atom() | nil
  def parent_module(:"Tango_Device"), do: nil
  def parent_module(:"Tango_Device_2"), do: :"Tango_Device"

  def parent_module(mod) do
    case Atom.to_string(mod) do
      "Tango_Device_" <> n ->
        case Integer.parse(n) do
          {v, ""} when v > 2 -> String.to_atom("Tango_Device_#{v - 1}")
          _ -> nil
        end

      _ ->
        nil
    end
  end

  @doc """
  Build the interface IR document for a Device interface module atom
  (e.g. `:"Tango_Device_5"`).

  Lists only the operations this interface *introduces*; inherited operations are
  reachable through `inherits`.
  """
  @spec walk(atom()) :: map()
  def walk(mod) when is_atom(mod) do
    _ = Code.ensure_loaded(mod)
    parent = parent_module(mod)
    _ = if parent, do: Code.ensure_loaded(parent)

    ops =
      mod.oe_get_interface()
      |> Enum.filter(fn {op, _tc} -> introduced_here?(op, parent) end)
      |> Enum.map(fn {op, optc} -> operation_node(op, optc) end)
      |> Enum.sort_by(& &1["name"])

    repo_id = to_string(mod.typeID())

    %{
      "kind" => "interface",
      "repo_id" => repo_id,
      "name" => interface_name(repo_id),
      "inherits" => if(parent, do: interface_name(to_string(parent.typeID())), else: nil),
      "operations" => ops
    }
  end

  # An operation is introduced here iff the parent interface does not also know it.
  defp introduced_here?(_op, nil), do: true

  defp introduced_here?(op, parent) do
    apply(parent, :oe_tc, [String.to_atom(to_string(op))]) == :undefined
  end

  # {ReturnTC, [InTC...], [OutTC...]} -> normalized operation node.
  # Parameters are positional (CORBA encodes them positionally and `oe_tc` carries
  # no parameter names). `out_args` is the IDL `out`/`inout` parameter list — empty
  # for every Tango op, but modelled structurally. Exceptions are not present in
  # the typecode (see moduledoc) and are intentionally absent here.
  defp operation_node(op, {ret, in_params, out_params}) do
    %{
      "name" => to_string(op),
      "return" => Tango.IR.TypeCode.walk(ret),
      "in_args" => Enum.map(in_params, &Tango.IR.TypeCode.walk/1),
      "out_args" => Enum.map(out_params, &Tango.IR.TypeCode.walk/1)
    }
  end

  # "IDL:Tango/Device_5:1.0" -> "Device_5"
  defp interface_name(repo_id) do
    repo_id
    |> String.replace_prefix("IDL:", "")
    |> String.replace_suffix(":1.0", "")
    |> String.split("/")
    |> List.last()
  end
end
