defmodule Tango.Codegen.RustFacade do
  @moduledoc """
  Emit the canonical **facade** — the payoff of the projection model (docs/13). A
  device author implements one canonical method per concept/verb; the generated
  `Facade<D>` wrapper answers every versioned wire operation by lifting the request
  in and projecting the reply out.

  ## What it generates

    * `pub trait TangoDevice` — the whole author-facing surface, one method per
      (concept, verb) the wire actually exposes:
      * `fn read_attribute(&mut self, name: &str) -> Result<Attribute, DevFailed>`
      * `fn write_attribute(&mut self, value: &Attribute) -> Result<(), DevFailed>`
      * `fn write_read_attribute(&mut self, value: &Attribute) -> Result<Attribute, DevFailed>`
      * `fn command_inout(&mut self, command: &str, argin: TangoAny) -> Result<TangoAny, DevFailed>`
    * `pub struct Facade<D: TangoDevice>(pub D)` + `impl <Device_N> for Facade<D>`
      up the inherits chain, each wire op overridden to adapt to the canonical
      method — so implementing `write_attribute` once answers `write_attributes`,
      `write_attributes_3`, and `write_attributes_4`.

  ## The concept↔operation binding is derived, not authored

  An op binds purely by shape, against the carrier structs the semantic maps name:

    * **read** — first arg `seq<string>` (names), return `seq<Carrier>`: call
      `read_<concept>(name)` and *project* to the requested carrier.
    * **write** — first arg `seq<Carrier>`, return `void`: *lift* each incoming
      carrier and call `write_<concept>(&value)`.
    * **write_read** — first arg `seq<Carrier>`, return `seq<Carrier2>`: lift in,
      call `write_read_<concept>`, project out (handles `write_read_attributes_5`'s
      `AttributeValue_4`-in / `AttributeValue_5`-out asymmetry for free).
    * **command** — first arg `string`, return `any`: `command_inout` is already
      `TangoAny`-in/`TangoAny`-out (its own canonical), so this is a pure pass
      through; the extra `DevSource`/`ClntIdent` args are ignored.

  A carrier whose `lift` is fallible (a `:via`/`:custom` carrier, e.g. the base
  `AttributeValue`) surfaces a lift failure as a `DevFailed` too.

  A wrapper newtype (rather than a blanket `impl<T: TangoDevice>`) is deliberate:
  it keeps coherence clean so hand-written `impl Device for MyDev` servers and
  canonical `Facade`-wrapped servers coexist.
  """

  alias Tango.Codegen.Rust

  @doc "Generate `facade.rs` from the resolved semantic `maps` and the interface IR."
  @spec generate([map()], [{String.t(), map()}]) :: %{source: String.t()}
  def generate(maps, interfaces) do
    index = carrier_index(maps)
    fallible = fallible_lift_carriers(maps)
    bindings = bindings(interfaces, index, fallible)

    max_depth = bindings |> Enum.map(& &1.depth) |> Enum.max(fn -> 0 end)
    depth = depths(interfaces)

    chain =
      interfaces
      |> Enum.filter(fn {name, _} -> depth[name] <= max_depth end)
      |> Enum.sort_by(fn {name, _} -> depth[name] end)

    impls = Enum.map_join(chain, "\n\n", &facade_impl(&1, bindings))

    source =
      [preamble(), trait_def(bindings), facade_struct(), impls]
      |> Enum.join("\n\n")
      |> Kernel.<>("\n")

    %{source: source}
  end

  # ---- concept / binding derivation --------------------------------------
  # carrier struct name -> canonical concept name. Includes `custom` carriers: a
  # projection/lift exists for them too (hand-written), so the facade wires them
  # like any other — one canonical impl answers the whole version ladder.
  defp carrier_index(maps) do
    for map <- maps,
        carrier <- map["carriers"] ++ Map.get(map, "custom", []),
        into: %{},
        do: {carrier, map["canonical"]}
  end

  # carriers whose `lift_<Carrier>` is fallible (`Result`): any `:custom` carrier
  # or any carrier that transforms a field via `:via` (see RustCanonical).
  defp fallible_lift_carriers(maps) do
    for map <- maps,
        carrier <- Map.get(map, "custom", []) ++ Map.keys(Map.get(map, "via", %{})),
        into: MapSet.new(),
        do: carrier
  end

  # Classify every op by shape into a read/write/write_read/command binding.
  defp bindings(interfaces, index, fallible) do
    d = depths(interfaces)

    for {iface, ir} <- interfaces,
        op <- ir["operations"] || [],
        b = classify(op, index, fallible),
        b != nil do
      Map.merge(b, %{iface: iface, depth: d[iface], op: op["name"], args: op["in_args"]})
    end
  end

  # returns a partial binding map (the shape-specific fields) or nil.
  defp classify(op, index, fallible) do
    args = op["in_args"] || []
    ret = op["return"]
    in_carrier = seq_struct_element(List.first(args))
    out_carrier = seq_struct_element(ret)

    cond do
      # read: names first, seq<Carrier> return
      names_first?(args) and known?(index, out_carrier) ->
        concept = index[out_carrier]
        %{verb: :read, concept: concept, method: verb_method(:read, concept), out: out_carrier}

      # write: seq<Carrier> first, void return
      known?(index, in_carrier) and void?(ret) ->
        concept = index[in_carrier]

        %{
          verb: :write,
          concept: concept,
          method: verb_method(:write, concept),
          in: in_carrier,
          in_fallible: MapSet.member?(fallible, in_carrier)
        }

      # write_read: seq<Carrier> first, seq<Carrier2> return
      known?(index, in_carrier) and known?(index, out_carrier) ->
        concept = index[in_carrier]

        %{
          verb: :write_read,
          concept: concept,
          method: verb_method(:write_read, concept),
          in: in_carrier,
          in_fallible: MapSet.member?(fallible, in_carrier),
          out: out_carrier
        }

      # command: string first, `any` return — TangoAny is its own canonical.
      string_first?(args) and any?(ret) ->
        %{verb: :command, method: "command_inout"}

      true ->
        nil
    end
  end

  defp verb_method(:read, concept), do: "read_" <> Macro.underscore(concept)
  defp verb_method(:write, concept), do: "write_" <> Macro.underscore(concept)
  defp verb_method(:write_read, concept), do: "write_read_" <> Macro.underscore(concept)

  defp known?(_index, nil), do: false
  defp known?(index, carrier), do: Map.has_key?(index, carrier)

  defp seq_struct_element(%{"kind" => "sequence", "element" => %{"kind" => "struct", "name" => n}}),
    do: n

  defp seq_struct_element(_), do: nil

  defp names_first?([%{"kind" => "sequence", "element" => %{"kind" => "string"}} | _]), do: true
  defp names_first?(_), do: false

  defp string_first?([%{"kind" => "string"} | _]), do: true
  defp string_first?(_), do: false

  defp void?(%{"kind" => "primitive", "name" => "void"}), do: true
  defp void?(_), do: false

  defp any?(%{"kind" => "primitive", "name" => "any"}), do: true
  defp any?(_), do: false

  # ---- inherits depth ----------------------------------------------------
  defp depths(interfaces) do
    by_name = Map.new(interfaces)
    Map.new(interfaces, fn {name, _} -> {name, depth_of(name, by_name)} end)
  end

  defp depth_of(name, by_name) do
    case by_name[name]["inherits"] do
      nil -> 0
      parent -> 1 + depth_of(parent, by_name)
    end
  end

  # ---- trait ------------------------------------------------------------
  # one method per unique (verb, concept); `command` is concept-less.
  defp trait_def(bindings) do
    methods =
      bindings
      |> Enum.map(&trait_method/1)
      |> Enum.uniq()
      |> Enum.sort()
      |> Enum.map_join("\n", &("    " <> &1))

    """
    /// Implement one canonical method per concept/verb; `Facade<Self>` then answers
    /// every versioned wire operation by lifting requests in and projecting replies.
    pub trait TangoDevice {
    #{methods}
    }\
    """
  end

  defp trait_method(%{verb: :read, method: m, concept: c}),
    do: "fn #{m}(&mut self, name: &str) -> Result<tango_types::canonical::#{c}, DevFailed>;"

  defp trait_method(%{verb: :write, method: m, concept: c}),
    do: "fn #{m}(&mut self, value: &tango_types::canonical::#{c}) -> Result<(), DevFailed>;"

  defp trait_method(%{verb: :write_read, method: m, concept: c}),
    do:
      "fn #{m}(&mut self, value: &tango_types::canonical::#{c}) -> Result<tango_types::canonical::#{c}, DevFailed>;"

  defp trait_method(%{verb: :command}),
    do: "fn command_inout(&mut self, command: &str, argin: TangoAny) -> Result<TangoAny, DevFailed>;"

  defp facade_struct do
    """
    /// Wraps a canonical `TangoDevice` and implements the versioned wire traits by
    /// lifting each request in and projecting each reply to the wire carrier.
    pub struct Facade<D: TangoDevice>(pub D);\
    """
  end

  # ---- per-interface impl blocks ----------------------------------------
  defp facade_impl({iface, _ir}, bindings) do
    overrides =
      bindings
      |> Enum.filter(&(&1.iface == iface))
      |> Enum.map_join("\n\n", &override_method/1)

    body = if overrides == "", do: "", else: "\n#{overrides}\n"

    "impl<D: TangoDevice> #{iface} for Facade<D> {#{body}}"
  end

  defp override_method(%{verb: :read, out: carrier} = b) do
    """
        fn #{b.op}(&mut self, #{params(b.args, [0])}) -> Result<Vec<#{carrier}>, DevFailed> {
            a0.iter()
                .map(|n| {
                    let v = self.0.#{b.method}(n)?;
                    tango_types::canonical::project_#{carrier}(&v).map_err(project_fault)
                })
                .collect()
        }\
    """
  end

  defp override_method(%{verb: :write, in: carrier} = b) do
    """
        fn #{b.op}(&mut self, #{params(b.args, [0])}) -> Result<(), DevFailed> {
            for c in a0.iter() {
                let value = #{lift_expr(carrier, b.in_fallible)};
                self.0.#{b.method}(&value)?;
            }
            Ok(())
        }\
    """
  end

  defp override_method(%{verb: :write_read, in: in_c, out: out_c} = b) do
    """
        fn #{b.op}(&mut self, #{params(b.args, [0])}) -> Result<Vec<#{out_c}>, DevFailed> {
            a0.iter()
                .map(|c| {
                    let value = #{lift_expr(in_c, b.in_fallible)};
                    let out = self.0.#{b.method}(&value)?;
                    tango_types::canonical::project_#{out_c}(&out).map_err(project_fault)
                })
                .collect()
        }\
    """
  end

  defp override_method(%{verb: :command} = b) do
    """
        fn #{b.op}(&mut self, #{params(b.args, [0, 1])}) -> Result<TangoAny, DevFailed> {
            self.0.command_inout(&a0, a1)
        }\
    """
  end

  # `lift_<Carrier>(c)` — fallible carriers (`:via`/`:custom`) return `Result`, so
  # a lift failure becomes a `DevFailed` like a projection failure.
  defp lift_expr(carrier, true),
    do: "tango_types::canonical::lift_#{carrier}(c).map_err(project_fault)?"

  defp lift_expr(carrier, _false), do: "tango_types::canonical::lift_#{carrier}(c)"

  # method params: index `i` is bound to `a<i>` if used, else `_a<i>`.
  defp params(args, used) do
    args
    |> Enum.with_index()
    |> Enum.map_join(", ", fn {node, i} ->
      name = if i in used, do: "a#{i}", else: "_a#{i}"
      "#{name}: #{Rust.rust_type(node)}"
    end)
  end

  defp preamble do
    """
    // @generated by scripts/gen_rust.exs (Tango.Codegen.RustFacade) — do not edit.
    #![allow(non_camel_case_types, non_snake_case, dead_code, unused_imports, unused_variables)]

    use tango_types::canonical::ProjectError;
    use tango_types::generated::*;
    use super::server::*;

    /// Map a canonical lift/projection failure to a Tango `DevFailed`. A device that
    /// implements one canonical method is served over every wire version; when a
    /// value cannot satisfy a version it is asked for (a required field the value
    /// never carried, or a value with no counterpart in that version's carrier), the
    /// facade returns a fault — never a panic at the dispatch boundary.
    fn project_fault(e: ProjectError) -> DevFailed {
        let (reason, desc) = match e {
            ProjectError::Unresolved(field) => (
                "API_UnresolvedCanonicalField",
                format!("canonical field `{field}` is unresolved for this attribute version"),
            ),
            ProjectError::Unmappable(what) => (
                "API_UnmappableCanonicalValue",
                format!("{what} has no counterpart in this version's carrier"),
            ),
        };
        DevFailed {
            errors: vec![DevError {
                reason: reason.to_string(),
                severity: ErrSeverity::ERR,
                desc,
                origin: "Tango.Facade projection".to_string(),
            }],
        }
    }\
    """
  end
end
