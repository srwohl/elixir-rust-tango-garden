defmodule Tango.Codegen.RustServer do
  @moduledoc """
  Emit a **runtime-agnostic** Rust device-server skeleton from the operation IR
  (`ir/*.iface.ir.json`, the Step-B interface layer).

  This deliberately makes *no* runtime opinion: no sockets, no event loop, no
  threading or allocator policy. It emits only the two things a server author
  needs — the *functions to implement* and the *objects to exchange* — exactly
  the "skeleton-driven, not runtime-heavy" split in docs/12:

    * one `trait <Iface>: <Parent>` per Device version, mirroring the IDL
      inheritance ladder via supertraits. Each operation is a method taking the
      decoded argument values and returning the decoded result. Methods have a
      default body that `unimplemented!()`s, so an author overrides only the ops
      their device actually serves (Tango's own model — a device need not support
      everything);
    * one `dispatch_<Iface>(dev, op, body)` per version: it decodes the request
      arguments with the proven `Cdr` codec, calls the trait method, and encodes
      the reply — then delegates unmatched names up the inherits chain. The
      author wires this to whatever transport they like.

  ## The `any`/pipe seam

  CORBA `any` (the `command_inout` carrier) and the deprecated pipe recursion
  have no Profile-A codec yet (see `Tango.Codegen.Rust`). Operations touching
  them still appear in the trait — so the surface is *complete* — but the
  affected argument/result slots are typed `Opaque` (raw CDR bytes) and their
  dispatch arm returns `Dispatch::UnsupportedCodec` rather than fabricating a
  decode. Honest enrichment seam: a later profile replaces `Opaque` with a typed
  value and the arm becomes a real decode∘call∘encode.
  """

  alias Tango.Codegen.Rust

  @doc """
  Generate `server.rs` from `interfaces` (a list of `{name, iface_ir}`), and
  return the supported operation/slot type nodes that the codec module must also
  emit (`extra` for `Tango.Codegen.Rust.generate/2`) so every type the traits
  name by hand exists in `generated.rs`.
  """
  @spec generate([{String.t(), map()}]) :: %{source: String.t(), type_nodes: [map()]}
  def generate(interfaces) do
    ordered = order_by_inherits(interfaces)

    blocks = Enum.map(ordered, fn {_name, iface} -> iface_block(iface) end)

    source =
      [prelude(), Enum.join(blocks, "\n\n")]
      |> Enum.join("\n\n")
      |> Kernel.<>("\n")

    %{source: source, type_nodes: type_nodes(ordered)}
  end

  # Every non-`any`/pipe arg & return node across all ops — the named composites
  # among these must be emitted into generated.rs for the traits to reference.
  defp type_nodes(interfaces) do
    for {_name, iface} <- interfaces,
        op <- iface["operations"],
        node <- [op["return"] | op["in_args"]],
        not Rust.unsupported?(node),
        do: node
  end

  # Rust item order is irrelevant, but emitting the ladder base-first reads
  # better: sort by the length of each interface's inherits chain.
  defp order_by_inherits(interfaces) do
    by_name = Map.new(interfaces)
    Enum.sort_by(interfaces, fn {_n, iface} -> chain_len(iface, by_name) end)
  end

  defp chain_len(%{"inherits" => nil}, _by_name), do: 0
  defp chain_len(%{"inherits" => parent}, by_name), do: 1 + chain_len(by_name[parent], by_name)

  # ---- per-interface trait + dispatch ------------------------------------
  defp iface_block(%{"name" => name, "inherits" => parent, "operations" => ops}) do
    trait_def(name, parent, ops) <> "\n\n" <> dispatch_def(name, parent, ops)
  end

  defp trait_def(name, parent, ops) do
    super_clause = if parent, do: ": #{parent}", else: ""

    methods =
      Enum.map_join(ops, "\n\n", fn op ->
        params =
          op["in_args"]
          |> Enum.with_index()
          |> Enum.map_join("", fn {node, i} -> ", a#{i}: #{slot_type(node)}" end)

        """
            /// IDL `#{name}::#{op["name"]}`#{seam_note(op)}
            fn #{method_ident(op["name"])}(&mut self#{params}) -> Result<#{slot_type(op["return"])}, DevFailed> {
                unimplemented!("#{name}::#{op["name"]} not implemented")
            }\
        """
      end)

    """
    pub trait #{name}#{super_clause} {
    #{methods}
    }\
    """
  end

  defp dispatch_def(name, parent, ops) do
    arms = Enum.map_join(ops, "\n", &dispatch_arm/1)

    fallback =
      if parent,
        do: "        other => dispatch_#{parent}(dev, other, body),",
        else: "        _ => Dispatch::UnknownOp,"

    """
    /// Decode args, call the matching `#{name}` method, encode the reply; names
    /// not introduced here delegate up the inherits chain.
    pub fn dispatch_#{name}<D: #{name}>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
        match op {
    #{arms}
    #{fallback}
        }
    }\
    """
  end

  defp dispatch_arm(op) do
    name = op["name"]

    if dispatchable?(op) do
      # arg decode is fallible: a malformed request body is a typed `Malformed`
      # outcome, never a panic.
      decode_lines =
        op["in_args"]
        |> Enum.with_index()
        |> Enum.map_join("", fn {node, i} ->
          "\n            let a#{i} = match <#{slot_type(node)} as Cdr>::cdr_decode(&mut r) { Ok(v) => v, Err(e) => return Dispatch::Malformed(e) };"
        end)

      arg_list = op["in_args"] |> Enum.with_index() |> Enum.map_join(", ", fn {_n, i} -> "a#{i}" end)

      # the method returns `Result<_, DevFailed>`: `Ok` encodes the reply, `Err`
      # becomes a `Fault` (an encoded DevFailed body) rather than a panic.
      reply =
        if void?(op["return"]) do
          """
          match dev.#{method_ident(name)}(#{arg_list}) {
                          Ok(()) => Dispatch::Reply(Vec::new()),
                          Err(f) => Dispatch::Fault(encode_reply(&f)),
                      }\
          """
        else
          """
          match dev.#{method_ident(name)}(#{arg_list}) {
                          Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                          Err(f) => Dispatch::Fault(encode_reply(&f)),
                      }\
          """
        end

      """
              #{inspect(name)} => {
                  let mut r = CdrReader::new(body);#{decode_lines}
                  #{reply}
              }\
      """
    else
      "        #{inspect(name)} => Dispatch::UnsupportedCodec,"
    end
  end

  # ---- predicates + type mapping -----------------------------------------
  defp dispatchable?(op) do
    Enum.all?([op["return"] | op["in_args"]], &(not Rust.unsupported?(&1)))
  end

  defp slot_type(node) do
    if Rust.unsupported?(node), do: "Opaque", else: Rust.rust_type(node)
  end

  defp void?(%{"kind" => "primitive", "name" => "void"}), do: true
  defp void?(_), do: false

  defp seam_note(op) do
    if dispatchable?(op), do: "", else: " — carries CORBA `any`/pipe; slots are `Opaque`"
  end

  # ---- prelude -----------------------------------------------------------
  defp prelude do
    """
    // @generated by scripts/gen_rust.exs (Tango.Codegen.RustServer) — do not edit.
    #![allow(non_camel_case_types, non_snake_case, dead_code, unused_imports, unused_variables, unused_mut)]

    use crate::cdr::{Cdr, CdrReader, CdrWriter, DecodeError};
    use crate::generated::*;

    /// Raw CDR bytes for a slot whose typed codec is not yet generated (CORBA
    /// `any`, or a type reaching the deprecated pipe recursion). The enrichment
    /// seam: a later profile replaces this with a typed value.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Opaque(pub Vec<u8>);

    /// Outcome of a dispatch:
    ///   * `Reply` — an encoded reply body;
    ///   * `Fault` — an encoded `DevFailed` body: the operation raised a Tango
    ///     user exception (the reply-status framing is the transport's job, as it
    ///     is for `Reply`);
    ///   * `Malformed` — the request arguments failed to decode (hostile / short
    ///     body), surfaced as a typed error rather than a panic;
    ///   * `UnknownOp` — no such operation on this interface or its parents;
    ///   * `UnsupportedCodec` — an operation on the `Opaque` (`any`/pipe) seam.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Dispatch {
        Reply(Vec<u8>),
        Fault(Vec<u8>),
        Malformed(DecodeError),
        UnknownOp,
        UnsupportedCodec,
    }

    /// Encode any `Cdr` value (a reply or a `DevFailed` fault body) to bytes.
    fn encode_reply<T: Cdr>(v: &T) -> Vec<u8> {
        let mut w = CdrWriter::new();
        v.cdr_encode(&mut w);
        w.into_bytes()
    }\
    """
  end

  # method/trait identifiers (op names are already snake; sanitise keywords).
  defp method_ident(name) when name in unquote(~w(as break const continue crate dyn else
        enum extern false fn for if impl in let loop match mod move mut pub ref return self
        Self static struct super trait true type unsafe use where while async await)),
       do: name <> "_"

  defp method_ident(name), do: name
end
