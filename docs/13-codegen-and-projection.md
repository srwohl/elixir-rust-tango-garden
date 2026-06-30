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
  in `rust/tango-codec/src/server.rs`. Faithful, complete, exact. This is *not*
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

- **Codec — Profile A, unbounded.** `Tango.Codegen.Rust` → `generated.rs`; IR
  node → Rust `struct`/`enum`/`union` + a `Cdr` trait. Proven by a cross-language
  differential: generated Rust `decode∘encode` of oracle bytes is byte-identical
  over **111/111** fixtures — 84 Profile-A goldens plus the 27 `TangoAny`
  carriers (`Vec`/`String`, `profile_bound` untouched).
- **CORBA `any` — the closed `TangoAny` projection.** `any` is the one
  dynamically-typed leaf, but Tango uses a *fixed, closed* carrier set, so it
  projects to a data-carrying `enum TangoAny` (27 variants). Both the variant set
  and each variant's exact wire TypeCode are derived from the oracle
  (`Tango.CDR.any_tags/0` + `any_typecode_bytes/1`, the same source `enc_any/2`
  uses), emitted as per-variant `const` TypeCode bytes; decode recovers the
  variant by matching the consumed TypeCode. This collapsed the old `any` seam:
  the whole `command_inout` family now decodes/encodes typed `TangoAny`. Only the
  deprecated, recursive `DevPipe*` ops remain on the `Opaque` seam (3 arms).
- **Server skeleton — low layer.** `Tango.Codegen.RustServer` → `server.rs`; 7
  traits mirroring the Device ladder via supertraits + 7 `dispatch_<Iface>`
  (decode args → call method → encode reply, delegating up the inherits chain).
  Default `unimplemented!()` bodies; `Dispatch::{Reply|UnknownOp|UnsupportedCodec}`.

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

So: the canonical/projection layer is the goal; `Any` (the last big mechanical
prerequisite) is now done, so the low layer is fully typed end to end; the
authored semantic map is the only genuinely new hand-work that remains.
