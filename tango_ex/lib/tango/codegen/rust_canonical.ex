defmodule Tango.Codegen.RustCanonical do
  @moduledoc """
  Emit the canonical model + typed projections from the resolved semantic maps
  (`semantic/*.map.json`) — the high layer of "typed projections over a canonical
  model" (docs/13).

  Per concept it generates:

    * a canonical `struct` (the field superset; a field absent in some carrier is
      `Option<T>`, "unresolved"). It reuses the carrier-leaf types already in
      `generated.rs` (`AttrValUnion`, `AttributeDim`, …) — it is *not* a wire type
      and carries no `Cdr`;
    * `lift_<Carrier>(&Carrier) -> Canonical` — total/infallible: a field the
      carrier lacks lifts to `None`;
    * `project_<Carrier>(&Canonical) -> Result<Carrier, ProjectError>` — fallible:
      an `Option` field that is `None` but required by the carrier is the explicit
      lossy edge, `Err(ProjectError::Unresolved(field))`, never a silent default.

  The map is self-contained (it carries each field's IR type node + the presence
  matrix), so this needs no IR access — it reuses `Tango.Codegen.Rust.rust_type/1`
  and `field_ident/1` so the canonical struct's field idents match the carriers'.
  """

  alias Tango.Codegen.Rust

  @doc """
  Generate `canonical.rs` from `maps` (the resolved semantic maps, string-keyed as
  decoded from `semantic/*.map.json`).
  """
  @spec generate([map()]) :: %{source: String.t()}
  def generate(maps) do
    blocks = Enum.map_join(maps, "\n\n", &concept_block/1)

    source =
      [preamble(), project_error(), blocks]
      |> Enum.join("\n\n")
      |> Kernel.<>("\n")

    %{source: source}
  end

  defp concept_block(%{"carriers" => carriers} = map) do
    custom = Map.get(map, "custom", [])

    edges =
      (Enum.map(carriers, fn c -> lift_fn(map, c) <> "\n\n" <> project_fn(map, c) end) ++
         Enum.map(custom, fn c -> custom_edges(map, c) end))
      |> Enum.join("\n\n")

    struct_def(map) <> "\n\n" <> edges
  end

  defp via_fields(map, carrier), do: map |> Map.get("via", %{}) |> Map.get(carrier, %{})

  # ---- canonical struct --------------------------------------------------
  defp struct_def(%{"canonical" => name, "fields" => fields}) do
    decls =
      Enum.map_join(fields, "\n", fn f ->
        "    pub #{Rust.field_ident(f["name"])}: #{field_type(f)},"
      end)

    """
    /// Canonical, version-neutral form. `Option` fields are the ones some carrier
    /// version lacks (unresolved on a lift from that version).
    #[derive(Debug, Clone, PartialEq)]
    pub struct #{name} {
    #{decls}
    }\
    """
  end

  defp field_type(%{"type" => t, "optional" => true}), do: "Option<#{Rust.rust_type(t)}>"
  defp field_type(%{"type" => t}), do: Rust.rust_type(t)

  # ---- lift: carrier -> canonical (total; fallible if any field is `:via`) --
  defp lift_fn(%{"canonical" => name, "fields" => fields} = map, carrier) do
    via = via_fields(map, carrier)

    inits =
      Enum.map_join(fields, "\n", fn f ->
        fname = f["name"]
        cf = f["presence"][carrier]

        val =
          cond do
            cf == nil ->
              "None"

            Map.has_key?(via, fname) ->
              conv = "crate::transforms::#{via[fname]}_lift(&c.#{Rust.field_ident(cf)})?"
              if f["optional"], do: "Some(#{conv})", else: conv

            f["optional"] ->
              "Some(c.#{Rust.field_ident(cf)}.clone())"

            true ->
              "c.#{Rust.field_ident(cf)}.clone()"
          end

        "        #{Rust.field_ident(fname)}: #{val},"
      end)

    if map_size(via) > 0 do
      """
      pub fn lift_#{carrier}(c: &crate::generated::#{carrier}) -> Result<#{name}, ProjectError> {
          Ok(#{name} {
      #{inits}
          })
      }\
      """
    else
      """
      pub fn lift_#{carrier}(c: &crate::generated::#{carrier}) -> #{name} {
          #{name} {
      #{inits}
          }
      }\
      """
    end
  end

  # ---- project: canonical -> carrier (fallible on unresolved / unmappable) --
  defp project_fn(%{"canonical" => name, "fields" => fields} = map, carrier) do
    via = via_fields(map, carrier)

    inits =
      fields
      |> Enum.filter(fn f -> f["presence"][carrier] != nil end)
      |> Enum.map_join("\n", fn f ->
        fname = f["name"]
        cf = f["presence"][carrier]

        val =
          cond do
            Map.has_key?(via, fname) ->
              # non-optional `:via` (the field is present on every carrier that
              # transforms it) — pass the canonical value by reference.
              "crate::transforms::#{via[fname]}_project(&a.#{Rust.field_ident(fname)})?"

            f["optional"] ->
              "a.#{Rust.field_ident(fname)}.clone()" <>
                ".ok_or(ProjectError::Unresolved(#{inspect(fname)}))?"

            true ->
              "a.#{Rust.field_ident(fname)}.clone()"
          end

        "            #{Rust.field_ident(cf)}: #{val},"
      end)

    """
    pub fn project_#{carrier}(a: &#{name}) -> Result<crate::generated::#{carrier}, ProjectError> {
        Ok(crate::generated::#{carrier} {
    #{inits}
        })
    }\
    """
  end

  # ---- custom carrier: whole lift/project is hand-written in transforms.rs --
  defp custom_edges(%{"canonical" => name}, carrier) do
    """
    pub fn lift_#{carrier}(c: &crate::generated::#{carrier}) -> Result<#{name}, ProjectError> {
        crate::transforms::lift_#{carrier}(c)
    }

    pub fn project_#{carrier}(a: &#{name}) -> Result<crate::generated::#{carrier}, ProjectError> {
        crate::transforms::project_#{carrier}(a)
    }\
    """
  end

  # ---- assembly ----------------------------------------------------------
  defp preamble do
    """
    // @generated by scripts/gen_rust.exs (Tango.Codegen.RustCanonical) — do not edit.
    #![allow(non_camel_case_types, non_snake_case, dead_code, unused_imports)]

    use crate::generated::*;\
    """
  end

  defp project_error do
    """
    /// A conversion failed, made explicit rather than silently defaulted:
    /// `Unresolved` — a canonical field is `None` but the target carrier requires
    /// it (the projection lossy edge); `Unmappable` — a `:via` transform has no
    /// counterpart for this value (e.g. an `any` attribute value with no
    /// `AttrValUnion` case).
    #[derive(Debug, Clone, PartialEq)]
    pub enum ProjectError {
        Unresolved(&'static str),
        Unmappable(&'static str),
    }\
    """
  end
end
