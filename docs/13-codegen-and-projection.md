# Codegen & the projection model

Status snapshot + the agreed direction for the language-codegen layer. Read
after docs/11 (the conformance corpus) and docs/12 (the interop strategy); this
is where those two land in actual generated code.

## The thesis

The public API we are building toward is **typed projections over a canonical
model**. Three load-bearing words:

- **canonical** — one version-neutral, semantic representation of each Tango
  concept (an attribute value, a command arg/result, device identity). It is a
  normalized *superset*, not any single wire version.
- **projection** — typed, total, pure edges between the canonical model and each
  versioned wire carrier. Reads *project* canonical out to the requested version;
  writes *lift* an incoming version in to canonical.
- **typed** — every edge has a real signature over generated carrier types; the
  compiler enforces exhaustiveness. No dynamically-typed soup at the seam.

```
            TangoDevice facade   (canonical-only API; author writes it once)
                     │
            canonical model      ← the hub
          ╱     │       │     ╲
     project  lift   project  lift     ← typed edges
        ╱       │       │       ╲
 AttributeValue_5  AttributeValue_4  ZMQ event body  …   ← wire carriers (spokes)
        │           │             │
      codec ───────────────────────────────────   ← proven Cdr bytes
```

The same canonical hub serves the client read, the server serve, and event
decode — collapsing three surfaces into one type with a fan of projections.
`Tango.DeviceProxy` already does informal typed version dispatch on the client
side (`read_attributes_5` vs `_4` over a shared CDR plane); the server facade is
its mirror.

## Two layers — both stay

- **Low layer = protocol truth (BUILT).** The per-version wire traits + dispatch
  in `rust/tango-server-api/src/server.rs`. Faithful, complete, exact. This is *not*
  what an author implements — it is the projection *target* and the thing that
  keeps the facade honest.
- **High layer = the facade (TO BUILD).** A generated `TangoDevice` trait the
  author implements once in canonical terms; a generated
  `impl Device_N for T: TangoDevice` for every version projects canonical to/from
  that version's carrier. Implement `read_attribute` once → `read_attributes_4`
  and `_5` both answered.

## The correctness property (already provable)

A projection layer must be **transparent on the wire** — it must not corrupt
interop. That is a commuting square, tested with the oracle we already have
(`Tango.CDR.Interp` fixtures, pinned to omniORB):

```
decode_V(bytes) |> lift_V |> project_V |> encode_V  ==  bytes        (transparency)
decode_4(bytes) |> lift_4 |> project_5 |> encode_5  ==  oracle_5      (cross-version)
```

The cross-version case is where the **lossy edges become explicit and typed**:
`lift_4` cannot invent `AttributeValue_5`'s `data_type`, so it must take it from
attribute config or mark it unresolved — a visible rule, never a silent default.

## What is BUILT (mechanical, done)

- **Codec — Profile A, unbounded.** `Tango.Codegen.Rust` → `tango-types/src/generated.rs`; IR
  node → Rust `struct`/`enum`/`union` + a `Cdr` trait. Proven by a cross-language
  differential: generated Rust `decode∘encode` of oracle bytes is byte-identical
  over **111/111** fixtures — 84 Profile-A goldens plus the 27 `TangoAny`
  carriers (`Vec`/`String`, `profile_bound` untouched).
- **CORBA `any` — the closed `TangoAny` projection.** `any` is the one
  dynamically-typed leaf, but Tango uses a *fixed, closed* carrier set, so it
  projects to a data-carrying `enum TangoAny` (27 variants). Both the variant set
  and each variant's exact wire TypeCode are derived from the oracle
  (`Tango.CDR.any_tags/0` + `any_typecode_bytes/1`, the same source `enc_any/2`
  uses), emitted as per-variant `const` TypeCode bytes. Encode emits that constant
  verbatim; **decode discriminates on the repo id** extracted from the incoming
  TypeCode (`tango_cdr::any_repo_id`, sourced from `Tango.CDR.any_repo_id/1`) rather than
  a whole-byte-string match — so a foreign encoder's semantically-equal TypeCode
  (a different `name`, extra members) still resolves. This collapsed the old `any`
  seam: the whole `command_inout` family now decodes/encodes typed `TangoAny`.
  `recursive_ref` (the `DevPipeDataElt` self-reference — pipes are a live Tango
  feature, not deprecated) is in scope too: it projects like any other named
  type, no `Box` needed since the self-embed is through `Vec<T>`. Only a bare
  `objref` remains on the `Opaque` seam, and no current Tango op actually uses one.
- **Server skeleton — low layer.** `Tango.Codegen.RustServer` → `tango-server-api/src/server.rs`; 7
  traits mirroring the Device ladder via supertraits + 7 `dispatch_<Iface>`
  (decode args → call method → encode reply, delegating up the inherits chain).
  Default `unimplemented!()` bodies; trait methods return `Result<Ret, DevFailed>`;
  `Dispatch::{Reply|Fault|Malformed|UnknownOp|UnsupportedCodec}`.

## Runtime hardening — the codec survives hostile input

The hand-written `tango-cdr` runtime and the emitters were hardened so the codec is
safe against real (untrusted, malformed) network bytes, not just the controlled
oracle bytes the differential feeds back in. Four fixes, each with its own proof
in `tango-types/tests/robustness.rs` + `tango-server-api/tests/facade.rs` (the
cases the differential structurally cannot reach):

- **Fallible decode.** `Cdr::cdr_decode` returns `Result<Self, DecodeError>` — a
  truncated buffer, a bad enum ordinal / union discriminant, a non-UTF-8 string,
  or trailing bytes are typed errors, never a panic. Every reader primitive is
  bounds-checked.
- **DoS guard.** A `sequence`/`string` length prefix is checked against the bytes
  that remain *before* allocating (each element needs ≥1 byte), so a crafted
  4-billion length is rejected with `LengthTooLarge` instead of an OOM
  `Vec::with_capacity`.
- **`Any` TypeCode robustness.** Decode matches the repo id (see above), tolerant
  of a foreign encoder's byte-non-identical TypeCode. *(Still worth a real
  cppTango `command_inout` capture to validate against a foreign encoder end to
  end; the brittleness is reduced, not the validation gap closed.)*
- **Byte order.** `CdrReader`/`CdrWriter` carry a `ByteOrder` (little by default,
  the Tango wire order — so the differential output is unchanged); a big-endian
  encapsulation round-trips, honouring the flag GIOP / a TypeCode encapsulation
  advertises.
- **Fault path, not panic.** Wire trait methods return `Result<Ret, DevFailed>`;
  dispatch turns `Ok` into `Reply`, a raised `DevFailed` into `Fault` (an encoded
  exception body — the GIOP reply-status framing is the transport's job, as for
  `Reply`), and an arg-decode failure into `Malformed`. The generated facade maps
  a `ProjectError` (a canonical value that can't satisfy the requested version) to
  a `DevFailed` via `project_fault` — the honesty of the typed lossy edge is kept
  all the way to the wire instead of being thrown away by `.expect()`.

## The unification — first cut BUILT (read path)

The canonical/projection layer now exists end to end for the read carriers,
proven by the commuting square:

- **Authored map → JSON.** `Tango.Semantic.Map` (+ `Semantic.Attribute` /
  `Semantic.AttributeConfig`) → `semantic/*.map.json`, schema-locked
  (`schema/tango-semantic.schema.json`, `scripts/check_semantic.py`) and
  idempotence-tested. The authored part is *thin* — a canonical name + the carrier
  set; the field superset, presence matrix, and `optional` flags are *derived* by
  resolving the family against the IR (a field absent in some carrier ⇒ `Option`).
  `Attribute` ← {`AttributeValue_4`, `_5`} has one `Option` (`data_type`);
  `AttributeConfig` ← {base, `_2`, `_3`, `_5`} has ten. All edges `direct`/`absent`
  — no transforms (those are Iteration 2).
- **Canonical + projections.** `Tango.Codegen.RustCanonical` → `tango-types/src/canonical.rs`:
  the canonical `struct`s + `lift_<Carrier>` (total) + `project_<Carrier>`
  (`Result`, `Err(ProjectError::Unresolved(field))` on a required `None`).
- **Facade (payoff).** `Tango.Codegen.RustFacade` → `tango-server-api/src/facade.rs`: `trait TangoDevice`
  (implement `read_attribute` once) + `Facade<D>` wrapper whose per-version
  `impl Device_N` adapters project. The concept↔op binding is *derived* (an op
  returning `seq<Carrier>` for a concept carrier); a wrapper newtype (not a
  blanket impl) keeps coherence clean beside hand-written device impls.
- **Proof.** `tango-types/tests/projection.rs` — transparency V∈{4,5}
  (`decode→lift→project→encode == oracle`), the lossy up-cast
  (`project_5(lift_4(x)) == Err(Unresolved("data_type"))`), and the safe down-cast;
  `tango-server-api/tests/facade.rs` — one `MyDev` answering both `read_attributes_4` and `_5`
  through dispatch. Negative control verified (perturbed `lift` fails the square).

### Iteration 2 — the legacy carriers, via transforms (BUILT)

The whole `Attribute` ladder is now covered. Two edge kinds beyond `direct`/`absent`
carry the genuinely-authored work, both bottoming out in a hand-written
`tango-types/src/transforms.rs` (the projection-layer parallel to `tango-cdr`):

- **`:via`** — a per-field transform. `AttributeValue_3` matches `_4`/`_5` except
  its `value` is a raw `any`; the map marks `value` `:via attr_value`, so `lift`/
  `project` route just that field through `transforms::attr_value_{lift,project}`
  (and the lift becomes fallible). The `any↔AttrValUnion` map is honestly
  **partial** — only the array-valued carriers align; scalars/state/encoded are a
  typed `ProjectError::Unmappable`, the two value models' mismatch made explicit.
- **`:custom`** — a whole-carrier hand-written transform. Base `AttributeValue`'s
  flat `dim_x`/`dim_y` (vs `r_dim`/`w_dim`) and missing `err_list`/`data_format`/
  `data_type` are a structural mismatch, so it is excluded from the superset and
  its `lift`/`project` are hand-written; the emitter just delegates.

The map extension is small: `via: %{carrier => %{field => transform}}` and
`custom: [carrier]` (schema v1). Proven in `tango-types/tests/projection.rs` (now 8): the
`attr_value` round-trip, the `_3` and base transparency squares, and the legacy
up-casts as typed `Unresolved`. The facade wires the *whole* ladder — one
`read_attribute` impl now answers `read_attributes` … `read_attributes_5`.

### Iteration 3 — the write path + command, all four verbs (BUILT)

The facade now binds every attribute-data operation, not just reads. An op's
*shape* selects one of four adapters (`Tango.Codegen.RustFacade`), each reusing the
same `lift`/`project` edges:

- **read** — `seq<string>` in, `seq<Carrier>` out: `read_<concept>` then project.
- **write** — `seq<Carrier>` in, `void` out: **lift** each carrier, `write_<concept>`.
- **write_read** — `seq<Carrier>` in, `seq<Carrier2>` out: lift in, `write_read_<concept>`,
  project out — so `write_read_attributes_5`'s `AttributeValue_4`-in / `_5`-out
  asymmetry falls out for free.
- **command** — `string` in, `any` out: `command_inout` is already `TangoAny`↔`TangoAny`
  (its own canonical), a pure pass-through; the extra `DevSource`/`ClntIdent` args
  are ignored (they belong to the request-context layer, not the data path).

So implementing `write_attribute` once answers `write_attributes`, `_3`, `_4`; and
`set_attribute_config*` binds too, giving `write_attribute_config` for free. **All
canonical `TangoDevice` methods now return `Result<_, DevFailed>`** (a real device
op can fault); a fallible `:via`/`:custom` lift surfaces as a `DevFailed` like a
projection does. Proven in `tango-server-api/tests/facade.rs` (now 6): read over `_4`+`_5`, write,
write_read (round trip through canonical), command (`TangoAny` doubled), plus the
unresolved-projection→`Fault` and malformed-body→`Malformed` cases.

Still deferred: **identity (`ClntIdent`)** — deliberately *not* threaded through the
facade. It is a single union passed as an arg, and (per cppTango) its only consumers
are the **BlackBox** (per-client request audit) and **locking** — neither built. It
is request *context*, not a data value, so it belongs at the dispatch/transport
boundary (where dispatch already decodes it) alongside the op name and, later, the
GIOP client address — not in the canonical device API. Model it (and its
normalization) when its consumer exists. Also deferred: **events**; the Elixir
consumer (retire `DeviceProxy`'s informal version-handling).

## Direction: mechanical before authored

When something must be *authored* (the semantic map), finish what is *mechanical*
first. Ordering:

1. **(mechanical) Model `Any` as a closed enum. — DONE.** Projected to
   `enum TangoAny` (see "What is BUILT"); the `command_inout` family is now typed
   dispatch, pipes alone stay `Opaque`. Proven by the same differential harness
   (27 added fixtures, with a negative control on TypeCode corruption).
2. **(mechanical) Commit** the codec + server backends.
3. **(authored) The semantic map → the unification.** Operation families
   (`read_attributes_{2..5}` = one op), the canonical field set, and the
   per-field version deltas. This is the enrichment seam (the IR `version` field,
   still null) — small, finite, never fabricated from typecodes. From it the
   canonical model, the `TangoDevice` facade, and the per-version projection
   adapters are all *generated*, proven by the commuting-square test above.

   The *derived input* to this authoring is now built mechanically:
   **`docs/14-version-deltas.md`** (`Tango.IR.VersionDeltas`,
   `scripts/version_deltas.exs`) lays out the two facts that are derivable rather
   than authored — the operation families (11 multi-version, e.g.
   `read_attributes` × 5) and the per-field carrier deltas (7 evolved structs,
   e.g. `AttributeValue_3→_4` changes `value: any → AttrValUnion` and adds
   `data_format`; `_4→_5` adds the lone `data_type`, the canonical "lift can't
   invent it" case). The report only *states* the deltas; the canonical superset
   and the lossy rules remain the authored choices, now made against facts.

So: the canonical/projection layer is the goal; `Any` (the last big mechanical
prerequisite) is now done, so the low layer is fully typed end to end; the
authored semantic map is the only genuinely new hand-work that remains.
