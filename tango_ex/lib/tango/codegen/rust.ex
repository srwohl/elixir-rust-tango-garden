defmodule Tango.Codegen.Rust do
  @moduledoc """
  Emit a Rust CORBA-CDR codec from the language-neutral IR.

  This is the first *native exemplar* backend (docs/12): it projects each IR node
  into a Rust `struct`/`enum`/`union` plus a `Cdr` trait implementation, the
  byte rules bottoming out in the hand-written `cdr.rs` runtime. The emitter is
  the optimization of what `Tango.CDR.Interp` already proves — the interpreter is
  the executable spec, this turns one node-shape into static Rust.

  ## Profile A (unbounded)

  Sequences become `Vec<T>` and strings `String`, so the unbounded Tango IDL
  translates with no `profile_bound` decision — the faithful base layer. The
  bounded/embedded-C projection is a later overlay on these same nodes.

  One leaf kind is out of scope and causes a type to be *skipped* (counted, not
  silently dropped): `objref` (no client here ever needs to marshal an object
  reference as a bare value — every one Tango hands out arrives as a whole
  `DeviceProxy`/IOR, not a struct field). `unsupported?/1` walks a node for it.

  `recursive_ref` (the `DevPipeDataElt` self-reference IDL uses for a pipe's
  nested-blob shape — pipes are a fully live Tango feature, not deprecated)
  *is* in scope: it projects to a plain named-type reference, exactly like a
  `struct`/`enum`/`union` reference by name. No `Box` is needed even though the
  type embeds itself — the embedding is through `Vec<T>` (`DevVarPipeDataEltArray`
  is `sequence<DevPipeDataElt>`), and `Vec<T>`'s own indirection already breaks
  the size cycle the same way `Box<T>` would for a direct self-embed.

  The value model is the natural typed Rust one: structs are structs, enums are
  fieldless `#[repr(u32)]` enums, unions are data-carrying enums. There is no
  generic `Value`; the IR tree-walk is recovered by Rust's type system.

  ## CORBA `any` — the closed `TangoAny` projection

  `any` is the one dynamically-typed leaf. It is *not* generic: Tango uses a
  fixed, closed set of `Any` carriers, so it projects to a data-carrying
  `enum TangoAny`. Both the variant set and each variant's exact wire TypeCode
  come from the oracle (`Tango.CDR.any_tags/0` + `any_typecode_bytes/1`) — the
  same source `enc_any/2` uses — so the projection cannot drift from the wire.
  On decode the consumed TypeCode bytes are matched against the per-variant
  constants to recover the variant.
  """

  # IDL primitive -> Rust scalar type.
  @prim %{
    "boolean" => "bool",
    "octet" => "u8",
    "short" => "i16",
    "ushort" => "u16",
    "long" => "i32",
    "ulong" => "u32",
    "longlong" => "i64",
    "ulonglong" => "u64",
    "float" => "f32",
    "double" => "f64",
    "void" => "()"
  }

  @unsupported_kinds ~w(objref)

  # CORBA `any` carrier tag -> the Rust payload type of its `TangoAny` variant
  # (`nil` = the void carrier, which has no payload). The tags and their wire
  # TypeCodes come from `Tango.CDR` (`enc_any/2`); this map is just the Rust
  # surface for each — the struct carriers reuse the generated golden structs.
  @any_payload %{
    dev_void: nil,
    dev_boolean: "bool",
    dev_short: "i16",
    dev_long: "i32",
    dev_float: "f32",
    dev_double: "f64",
    dev_ushort: "u16",
    dev_ulong: "u32",
    dev_uchar: "u8",
    dev_long64: "i64",
    dev_ulong64: "u64",
    dev_string: "String",
    dev_state: "u32",
    dev_encoded: "DevEncoded",
    dev_var_string_array: "Vec<String>",
    dev_var_short_array: "Vec<i16>",
    dev_var_long_array: "Vec<i32>",
    dev_var_ushort_array: "Vec<u16>",
    dev_var_ulong_array: "Vec<u32>",
    dev_var_long64_array: "Vec<i64>",
    dev_var_ulong64_array: "Vec<u64>",
    dev_var_float_array: "Vec<f32>",
    dev_var_boolean_array: "Vec<bool>",
    dev_var_double_array: "Vec<f64>",
    dev_var_char_array: "Vec<u8>",
    dev_var_long_string_array: "DevVarLongStringArray",
    dev_var_double_string_array: "DevVarDoubleStringArray"
  }

  @rust_keywords ~w(as break const continue crate dyn else enum extern false fn
                    for if impl in let loop match mod move mut pub ref return
                    self Self static struct super trait true type unsafe use
                    where while async await abstract become box do final macro
                    override priv typeof unsized virtual yield try)

  @doc """
  Generate the full `generated.rs` source plus the coverage split.

  `goldens` is a list of `{name, ir_map}` (string-keyed IR, as decoded from
  `ir/*.ir.json`). Returns `%{source:, covered:, skipped:}` where `covered` /
  `skipped` are sorted type-name lists.
  """
  @spec generate([{String.t(), map()}], [map()]) :: %{
          source: String.t(),
          covered: [String.t()],
          skipped: [String.t()]
        }
  def generate(goldens, extra \\ []) do
    {supported, skipped} =
      Enum.split_with(goldens, fn {_name, ir} -> not unsupported?(ir) end)

    # Named composite definitions, deduped across every supported golden plus any
    # `extra` nodes (e.g. operation arg/return types referenced by the server
    # skeleton but not present in any data-type golden, like DevSource).
    defs =
      supported
      |> Enum.reduce(%{}, fn {_name, ir}, acc -> collect_defs(ir, acc) end)
      |> then(fn acc -> Enum.reduce(extra, acc, &collect_defs/2) end)

    # Top-level alias goldens get a readable `pub type` (the underlying type
    # already carries `Cdr`); they are not named composites.
    aliases =
      for {name, %{"kind" => "alias"} = ir} <- supported,
          do: "pub type #{ident(name)} = #{rust_type(ir)};"

    # roundtrip dispatch: golden name -> decode∘encode of its top Rust type, plus
    # one arm per `TangoAny` variant (keyed `any/<tag>`) so every Any carrier is
    # exercised directly, not only through the goldens that embed `any`.
    arms =
      supported
      |> Enum.map(fn {name, ir} -> {name, rust_type(ir)} end)
      |> Enum.sort()
      |> Enum.map(fn {name, ty} -> "        #{inspect(name)} => rt::<#{ty}>(bytes)," end)

    any_arms =
      for tag <- Tango.CDR.any_tags(),
          do: "        #{inspect(any_fixture_name(tag))} => rt::<TangoAny>(bytes),"

    source =
      [
        preamble(),
        Enum.sort(aliases) |> join_blocks(),
        defs |> Enum.sort_by(&elem(&1, 0)) |> Enum.map(&elem(&1, 1)) |> join_blocks(),
        tango_any_def(),
        roundtrip(arms ++ any_arms)
      ]
      |> Enum.reject(&(&1 in [nil, ""]))
      |> Enum.join("\n\n")
      |> Kernel.<>("\n")

    %{
      source: source,
      covered: supported |> Enum.map(&elem(&1, 0)) |> Enum.sort(),
      skipped: skipped |> Enum.map(&elem(&1, 0)) |> Enum.sort()
    }
  end

  @doc "True if `node` transitively contains a Profile-A-unsupported leaf."
  @spec unsupported?(map()) :: boolean()
  def unsupported?(%{"kind" => k}) when k in @unsupported_kinds, do: true
  def unsupported?(%{} = node), do: node |> children() |> Enum.any?(&unsupported?/1)
  def unsupported?(_), do: false

  # ---- named-composite collection ---------------------------------------
  @doc false
  def collect_defs(node, acc) do
    acc =
      case node do
        %{"kind" => k, "name" => name} when k in ~w(struct exception enum union) ->
          src = type_def(node)

          case Map.get(acc, name) do
            nil -> Map.put(acc, name, src)
            ^src -> acc
            _ -> raise "conflicting Rust defs for #{name} across goldens"
          end

        _ ->
          acc
      end

    node |> children() |> Enum.reduce(acc, &collect_defs/2)
  end

  # children that may carry nested named composites (and unsupported leaves).
  defp children(%{"kind" => k, "fields" => fs}) when k in ~w(struct exception),
    do: Enum.map(fs, & &1["type"])

  defp children(%{"kind" => "union", "discriminant" => d, "cases" => cs}),
    do: [d | Enum.map(cs, & &1["type"])]

  defp children(%{"kind" => "sequence", "element" => el}), do: [el]
  defp children(%{"kind" => "array", "element" => el}), do: [el]
  defp children(%{"kind" => "alias", "aliased" => a}), do: [a]
  defp children(_), do: []

  # ---- type references ---------------------------------------------------
  @doc false
  def rust_type(%{"kind" => "alias", "aliased" => a}), do: rust_type(a)
  def rust_type(%{"kind" => "primitive", "name" => "any"}), do: "TangoAny"
  def rust_type(%{"kind" => "primitive", "name" => n}), do: Map.fetch!(@prim, n)
  def rust_type(%{"kind" => k}) when k in ~w(string wstring), do: "String"
  def rust_type(%{"kind" => "sequence", "element" => el}), do: "Vec<#{rust_type(el)}>"

  def rust_type(%{"kind" => "array", "element" => el, "length" => n}),
    do: "[#{rust_type(el)}; #{n}]"

  def rust_type(%{"kind" => k, "name" => name})
      when k in ~w(struct exception enum union recursive_ref),
      do: ident(name)

  # ---- per-kind type definitions ----------------------------------------
  defp type_def(%{"kind" => k, "name" => name, "fields" => fields})
       when k in ~w(struct exception) do
    decls =
      Enum.map_join(fields, "\n", fn f ->
        "    pub #{field_ident(f["name"])}: #{rust_type(f["type"])},"
      end)

    encs =
      Enum.map_join(fields, "\n", fn f ->
        "        self.#{field_ident(f["name"])}.cdr_encode(w);"
      end)

    decs =
      Enum.map_join(fields, "\n", fn f ->
        "            #{field_ident(f["name"])}: <#{rust_type(f["type"])} as Cdr>::cdr_decode(r)?,"
      end)

    """
    #[derive(Debug, Clone, PartialEq)]
    pub struct #{ident(name)} {
    #{decls}
    }
    impl Cdr for #{ident(name)} {
        fn cdr_encode(&self, w: &mut CdrWriter) {
    #{encs}
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            Ok(Self {
    #{decs}
            })
        }
    }\
    """
    |> blank_body_fix()
  end

  defp type_def(%{"kind" => "enum", "name" => name, "members" => members}) do
    variants =
      Enum.map_join(members, "\n", fn m -> "    #{variant_ident(m["name"])} = #{m["value"]}," end)

    arms =
      Enum.map_join(members, "\n", fn m ->
        "            #{m["value"]} => Self::#{variant_ident(m["name"])},"
      end)

    """
    #[derive(Debug, Clone, Copy, PartialEq)]
    #[repr(u32)]
    pub enum #{ident(name)} {
    #{variants}
    }
    impl Cdr for #{ident(name)} {
        fn cdr_encode(&self, w: &mut CdrWriter) {
            w.u32(*self as u32);
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            Ok(match r.u32()? {
    #{arms}
                x => return Err(DecodeError::BadEnum { ty: #{inspect(ident(name))}, ordinal: x }),
            })
        }
    }\
    """
  end

  defp type_def(%{"kind" => "union", "name" => name, "discriminant" => disc, "cases" => cases}) do
    unless match?(%{"kind" => "enum"}, disc) do
      raise "union #{name}: only enum discriminants are modelled (got #{inspect(disc["kind"])})"
    end

    variants =
      Enum.map_join(cases, "\n", fn c ->
        "    #{variant_ident(c["label"])}(#{rust_type(c["type"])}),"
      end)

    encs =
      Enum.map_join(cases, "\n", fn c ->
        "            Self::#{variant_ident(c["label"])}(x) => { w.u32(#{c["label_value"]}); x.cdr_encode(w); }"
      end)

    decs =
      Enum.map_join(cases, "\n", fn c ->
        "            #{c["label_value"]} => Self::#{variant_ident(c["label"])}(<#{rust_type(c["type"])} as Cdr>::cdr_decode(r)?),"
      end)

    """
    #[derive(Debug, Clone, PartialEq)]
    pub enum #{ident(name)} {
    #{variants}
    }
    impl Cdr for #{ident(name)} {
        fn cdr_encode(&self, w: &mut CdrWriter) {
            match self {
    #{encs}
            }
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            Ok(match r.u32()? {
    #{decs}
                x => return Err(DecodeError::BadUnion { ty: #{inspect(ident(name))}, disc: x }),
            })
        }
    }\
    """
  end

  # ---- the closed CORBA `any` projection ---------------------------------
  # `enum TangoAny`: one variant per Tango Any carrier, each preceded on the wire
  # by a fixed per-variant TypeCode constant taken verbatim from the oracle. The
  # void carrier has no payload; the rest carry a single typed value.
  defp tango_any_def do
    tags = Tango.CDR.any_tags()

    # The encode-side TypeCode bytes stay a per-variant constant (unchanged wire
    # output). Decode discriminates on the *repo id* extracted from the incoming
    # TypeCode (`cdr::any_repo_id`), not a whole-byte-string match — so a foreign
    # encoder's semantically-equal TypeCode still resolves to the right variant.
    tc_consts =
      Enum.map_join(tags, "\n", fn tag ->
        bytes = Tango.CDR.any_typecode_bytes(tag) |> :binary.bin_to_list() |> Enum.join(", ")
        "const #{tc_const(tag)}: &[u8] = &[#{bytes}];"
      end)

    repo_consts =
      tags
      |> Enum.reject(&(Tango.CDR.any_repo_id(&1) == nil))
      |> Enum.map_join("\n", fn tag ->
        "const #{repo_const(tag)}: &str = #{inspect(Tango.CDR.any_repo_id(tag))};"
      end)

    variants =
      Enum.map_join(tags, "\n", fn tag ->
        case @any_payload[tag] do
          nil -> "    #{any_variant(tag)},"
          ty -> "    #{any_variant(tag)}(#{ty}),"
        end
      end)

    encs =
      Enum.map_join(tags, "\n", fn tag ->
        case @any_payload[tag] do
          nil ->
            "            Self::#{any_variant(tag)} => w.any_typecode(#{tc_const(tag)}),"

          _ty ->
            "            Self::#{any_variant(tag)}(v) => { w.any_typecode(#{tc_const(tag)}); v.cdr_encode(w); }"
        end
      end)

    # decode arms keyed by repo id; the void carrier (no repo id) is the
    # `repo.is_none()` case.
    void_tag = Enum.find(tags, &(Tango.CDR.any_repo_id(&1) == nil))

    decs =
      tags
      |> Enum.reject(&(&1 == void_tag))
      |> Enum.map(fn tag ->
        case @any_payload[tag] do
          nil ->
            "if repo == Some(#{repo_const(tag)}) { Self::#{any_variant(tag)} }"

          ty ->
            "if repo == Some(#{repo_const(tag)}) { Self::#{any_variant(tag)}(<#{ty} as Cdr>::cdr_decode(r)?) }"
        end
      end)
      |> Enum.join("\n            else ")

    void_arm =
      if void_tag,
        do: "if repo.is_none() { Self::#{any_variant(void_tag)} }\n            else ",
        else: ""

    primitive_decs = """
    match tango_cdr::any_typecode_kind(tc, order)? {
                1 => return Ok(Self::DevVoid),
                2 => return Ok(Self::DevShort(<i16 as Cdr>::cdr_decode(r)?)),
                3 => return Ok(Self::DevLong(<i32 as Cdr>::cdr_decode(r)?)),
                4 => return Ok(Self::DevUshort(<u16 as Cdr>::cdr_decode(r)?)),
                5 => return Ok(Self::DevUlong(<u32 as Cdr>::cdr_decode(r)?)),
                6 => return Ok(Self::DevFloat(<f32 as Cdr>::cdr_decode(r)?)),
                7 => return Ok(Self::DevDouble(<f64 as Cdr>::cdr_decode(r)?)),
                8 => return Ok(Self::DevBoolean(<bool as Cdr>::cdr_decode(r)?)),
                10 => return Ok(Self::DevUchar(<u8 as Cdr>::cdr_decode(r)?)),
                18 => return Ok(Self::DevString(<String as Cdr>::cdr_decode(r)?)),
                23 => return Ok(Self::DevLong64(<i64 as Cdr>::cdr_decode(r)?)),
                24 => return Ok(Self::DevUlong64(<u64 as Cdr>::cdr_decode(r)?)),
                _ => {}
            }
    """

    """
    #{tc_consts}

    #{repo_consts}

    /// CORBA `any` as the closed set of Tango carriers. Encode emits each variant's
    /// TypeCode constant verbatim; decode recovers the variant from the *repo id*
    /// of the incoming TypeCode (`cdr::any_repo_id`), the stable identity — robust
    /// to a foreign encoder whose TypeCode is not byte-identical to ours.
    #[derive(Debug, Clone, PartialEq)]
    pub enum TangoAny {
    #{variants}
    }
    impl Cdr for TangoAny {
        fn cdr_encode(&self, w: &mut CdrWriter) {
            match self {
    #{encs}
            }
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            let order = r.order;
            let tc = r.any_typecode()?;
            #{String.trim_trailing(primitive_decs)}
            let repo = tango_cdr::any_repo_id(tc, order)?;
            Ok(#{void_arm}#{decs}
            else { return Err(DecodeError::UnknownAnyTypeCode) })
        }
    }\
    """
  end

  # dev_long -> "DevLong"; dev_var_char_array -> "DevVarCharArray".
  defp any_variant(tag), do: tag |> Atom.to_string() |> Macro.camelize()
  defp tc_const(tag), do: "TC_" <> (tag |> Atom.to_string() |> String.upcase())
  defp repo_const(tag), do: "REPO_" <> (tag |> Atom.to_string() |> String.upcase())

  @doc "Stable golden name for the direct `TangoAny` fixture of `tag` (`any/<tag>`)."
  def any_fixture_name(tag), do: "any/#{tag}"

  # An empty struct renders `pub struct X {\n\n}` — tidy the doubled blank line.
  defp blank_body_fix(src), do: String.replace(src, "{\n\n}", "{}")

  # ---- assembly helpers --------------------------------------------------
  defp preamble do
    """
    // @generated by scripts/gen_rust.exs (Tango.Codegen.Rust) — do not edit.
    #![allow(non_camel_case_types, non_snake_case, dead_code, unused_imports)]

    use tango_cdr::{Cdr, CdrReader, CdrWriter, DecodeError};\
    """
  end

  defp roundtrip(arms) do
    """
    /// Decode the named golden from `bytes`, then re-encode it. The differential
    /// test asserts the result equals `bytes`. Returns `None` for an uncovered
    /// name, and surfaces a decode failure as `Some(Err(..))` (never a panic).
    pub fn roundtrip(name: &str, bytes: &[u8]) -> Option<Result<Vec<u8>, DecodeError>> {
        fn rt<T: Cdr>(bytes: &[u8]) -> Result<Vec<u8>, DecodeError> {
            let mut r = CdrReader::new(bytes);
            let v = T::cdr_decode(&mut r)?;
            if !r.at_end() {
                return Err(DecodeError::TrailingBytes {
                    unconsumed: r.remaining(),
                });
            }
            let mut w = CdrWriter::new();
            v.cdr_encode(&mut w);
            Ok(w.into_bytes())
        }
        Some(match name {
    #{Enum.join(arms, "\n")}
            _ => return None,
        })
    }\
    """
  end

  defp join_blocks([]), do: ""
  defp join_blocks(blocks), do: Enum.join(blocks, "\n\n")

  # ---- identifier sanitation --------------------------------------------
  defp ident(name), do: name

  @doc "Rust-safe field identifier for a Tango field name (matches the carrier structs)."
  def field_ident(name), do: keyword_safe(name)
  defp variant_ident(name), do: keyword_safe(name)

  defp keyword_safe(name) when name in @rust_keywords, do: name <> "_"
  defp keyword_safe(name), do: name
end
