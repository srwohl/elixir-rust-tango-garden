defmodule Tango.IR.TypeCode do
  @moduledoc """
  Walk an `ic`-generated CORBA TypeCode term into the language-neutral Tango IR.

  This is the Step-0 derivation: the IDL is the source of truth, `ic` is the
  parser we already have, and its TypeCode output (the `tc/0` literal in each
  `generated/erl_corba/Tango_*.erl` module) is a complete structural encoding of
  the IDL schema. This module normalizes that host-shaped Erlang term into a
  host-free map that `Tango.IR.Canonical` serializes to JSON.

  What this layer covers is exactly IDL layer-2 (the type schema). The accreted
  Tango facts the IDL cannot express — version dispatch (`Device_3..7`), the ZMQ
  event shape, and embedded `profile_bound` caps — are *enrichment* added on top
  of this output, not produced here. We seed the enrichment seams (`profile_bound`
  defaults to `null`) so a profile can fill them later.
  """

  @doc "Walk a top-level TypeCode term (union/struct/enum/alias/...) into IR."
  @spec walk(term()) :: map()
  def walk(tc), do: tc_node(tc)

  # --- union: {tk_union, id, name, discriminant_tc, default_index, cases} ------
  # `cases` are `{label, field_name, member_tc}`. For an enum-switched union the
  # `label` is the enum *identifier string*; we resolve it to its integer here so
  # consumers never have to infer the discriminant value from member order.
  defp tc_node({:tk_union, repo, name, disc_tc, default_idx, cases}) do
    disc = tc_node(disc_tc)
    labels = enum_index(disc)

    %{
      "kind" => "union",
      "repo_id" => to_string(repo),
      "name" => to_string(name),
      "discriminant" => disc,
      "default_case" => if(default_idx < 0, do: nil, else: default_idx),
      "cases" =>
        Enum.map(cases, fn {label, field, member_tc} ->
          %{
            "label" => to_string(label),
            "label_value" => Map.get(labels, to_string(label)),
            "field" => to_string(field),
            "type" => tc_node(member_tc)
          }
        end)
    }
  end

  # --- enum: {tk_enum, id, name, [member_string]} -----------------------------
  # CORBA enums are positional; the integer value IS the list index.
  defp tc_node({:tk_enum, repo, name, members}) do
    %{
      "kind" => "enum",
      "repo_id" => to_string(repo),
      "name" => to_string(name),
      "members" =>
        members
        |> Enum.with_index()
        |> Enum.map(fn {m, i} -> %{"name" => to_string(m), "value" => i} end)
    }
  end

  # --- recursive reference -----------------------------------------------------
  # ic breaks a self-referential type (e.g. DevPipeDataElt's `inner_blob`) by
  # emitting the inner occurrence as a tk_struct/tk_union whose body is a bare
  # module-name atom instead of members — CORBA's tk_recursive. We model it as a
  # host-neutral reference keyed by repo_id; a consumer resolves the cycle by id
  # against the enclosing definition (the Erlang module atom is dropped).
  defp tc_node({:tk_struct, repo, name, ref}) when is_atom(ref),
    do: %{"kind" => "recursive_ref", "repo_id" => to_string(repo), "name" => to_string(name)}

  defp tc_node({:tk_union, repo, name, ref}) when is_atom(ref),
    do: %{"kind" => "recursive_ref", "repo_id" => to_string(repo), "name" => to_string(name)}

  # --- struct: {tk_struct, id, name, [{field, tc}]} ---------------------------
  defp tc_node({:tk_struct, repo, name, members}) do
    %{
      "kind" => "struct",
      "repo_id" => to_string(repo),
      "name" => to_string(name),
      "fields" =>
        Enum.map(members, fn {fname, ftc} ->
          %{"name" => to_string(fname), "type" => tc_node(ftc)}
        end)
    }
  end

  # --- exception: {tk_except, id, name, [{field, tc}]} ------------------------
  # Same member shape as a struct, distinct tag. DevFailed / MultiDevFailed —
  # the whole error path — are exceptions, so this is a first-class IR kind.
  defp tc_node({:tk_except, repo, name, members}) do
    %{
      "kind" => "exception",
      "repo_id" => to_string(repo),
      "name" => to_string(name),
      "fields" =>
        Enum.map(members, fn {fname, ftc} ->
          %{"name" => to_string(fname), "type" => tc_node(ftc)}
        end)
    }
  end

  # --- sequence: {tk_sequence, element_tc, bound} (bound 0 == unbounded) -------
  defp tc_node({:tk_sequence, elem, bound}) do
    %{
      "kind" => "sequence",
      "element" => tc_node(elem),
      "idl_bound" => zero_to_nil(bound),
      "profile_bound" => nil
    }
  end

  # --- string / wstring: {tk_string, bound} -----------------------------------
  defp tc_node({:tk_string, bound}),
    do: %{"kind" => "string", "idl_bound" => zero_to_nil(bound), "profile_bound" => nil}

  defp tc_node({:tk_wstring, bound}),
    do: %{"kind" => "wstring", "idl_bound" => zero_to_nil(bound), "profile_bound" => nil}

  # --- array: {tk_array, element_tc, length} ----------------------------------
  defp tc_node({:tk_array, elem, length}),
    do: %{"kind" => "array", "element" => tc_node(elem), "length" => length}

  # --- alias: {tk_alias, id, name, aliased_tc} --------------------------------
  defp tc_node({:tk_alias, repo, name, aliased}),
    do: %{
      "kind" => "alias",
      "repo_id" => to_string(repo),
      "name" => to_string(name),
      "aliased" => tc_node(aliased)
    }

  # --- objref: {tk_objref, id, name} ------------------------------------------
  defp tc_node({:tk_objref, repo, name}),
    do: %{"kind" => "objref", "repo_id" => to_string(repo), "name" => to_string(name)}

  # --- primitives: bare atoms like :tk_double, :tk_boolean, :tk_longlong ------
  defp tc_node(prim) when is_atom(prim) do
    case Atom.to_string(prim) do
      "tk_" <> rest -> %{"kind" => "primitive", "name" => rest}
      other -> %{"kind" => "unknown", "raw" => other}
    end
  end

  # --- anything we have not modelled yet: fail loud-but-structured ------------
  defp tc_node(other), do: %{"kind" => "unknown", "raw" => inspect(other)}

  defp zero_to_nil(0), do: nil
  defp zero_to_nil(n) when is_integer(n), do: n

  # name -> integer value map for an enum IR node (used to resolve union labels)
  defp enum_index(%{"kind" => "enum", "members" => members}),
    do: Map.new(members, fn %{"name" => n, "value" => v} -> {n, v} end)

  defp enum_index(_), do: %{}
end
