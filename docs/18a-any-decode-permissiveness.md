# Detour: `TangoAny` decode must accept bare primitive TypeCodes

Surfaced mid-C2 (docs/18) live-proving `command_inout` against a real
TangoTest device; fixed same session, 2026-07-03. Scoped detour, not a
revision to the C2 task boundaries.

## The bug

`TangoAny::cdr_decode` classified an incoming CORBA `any` purely by repo id
(`tango_cdr::any_repo_id`), on the assumption that every TypeCode on the wire
is a named, repo-id-bearing form (`tk_struct`/`tk_enum`/`tk_alias`, kinds
15/17/21). Calling TangoTest's `DevLong` command (which just echoes its
argument — `Tango::DevLong dev_long(Tango::DevLong argin)` in
`TangoTest.cpp`, wired through `extract`/`insert` in `TangoTestClass.cpp`)
live returned `Decode(BadTypeCodeKind(3))` — TCKind 3 is `tk_long`, a bare
primitive TypeCode with no repo id at all.

The root cause is upstream, in cppTango/omniORB's C++ mapping, not a wire
oddity specific to this device: `Tango::DevLong` and its scalar siblings
(`DevBoolean`, `DevShort`, `DevUShort`, `DevULong`, `DevFloat`, `DevDouble`,
`DevUChar`, `DevLong64`, `DevULong64`, `DevString`, `DevVoid`) are IDL
`typedef`s of plain CORBA primitives (`typedef long DevLong;` etc.) — the
generated C++ type *is* `CORBA::Long`, with no distinct wrapper class, so
inserting one into an `Any` uses the primitive's own TypeCode singleton
(`CORBA::_tc_long`), never a Tango-specific alias. Named *structured* types
(sequences, structs, enums, unions — `DevVarLongArray`, `DevVarLongStringArray`,
`DevState`, `DevEncoded`, ...) *do* get their own generated wrapper class and
`_tc_*` singleton carrying `IDL:Tango/...:1.0`, which is why those already
decoded correctly through the repo-id path (proven live via `DbImportDevice`'s
`DevVarLongStringArray` reply, and previously via server-side dispatch tests)
— this bug was confined to the 12 primitive scalar carriers.

cppTango's own client side (`DeviceData::get_type()` in
`src/client/DeviceData.cpp`) already treats this as normal: it classifies a
received `any` by TypeCode *kind*, not solely by repo id. `TangoAny` needed
the same permissiveness on decode.

## The fix (first slice)

Two rules, kept distinct on purpose:

- **Encode stays canonical.** `TangoAny::cdr_encode` is unchanged — it always
  emits our stable Tango TypeCode constants (with repo ids), matching the
  docs/11 canonical corpus other languages are golden-tested against. This
  detour is a decode-side interop fix, not a wire-format change we control.
- **Decode is permissive.** `CdrReader::any_typecode` now accepts bare
  primitive TCKinds (0 `tk_null`, 1 `tk_void`, 2–10 `tk_short`..`tk_octet`,
  18 `tk_string`, 23 `tk_longlong`, 24 `tk_ulonglong`) alongside the existing
  15/17/21 encapsulated forms. A new `tango_cdr::any_typecode_kind` exposes
  the raw TCKind; the generated `TangoAny::cdr_decode` tries a TCKind-based
  primitive match first (12 arms, one per scalar carrier) and only falls back
  to the repo-id path for everything else.

Changed, generator-first (nothing hand-patched in `generated.rs`):

- `tango_ex/lib/tango/codegen/rust.ex` — emits the TCKind match arms ahead of
  the repo-id dispatch in `TangoAny::cdr_decode`.
- `rust/tango-cdr/src/lib.rs` — `CdrReader::any_typecode` accepts the bare
  primitive forms; `any_typecode_kind` added.
- `rust/tango-types/src/generated.rs` — regenerated (regen-idempotence
  confirmed: `scripts/check_rust_regen.sh` reproduces this diff exactly).
- `rust/tango-types/tests/robustness.rs` — a fixture test pinning `tk_long`
  with no repo id to `TangoAny::DevLong`.

## What is confirmed already correct, not in scope for this detour

Live-verified in the same session, so left alone:

- **Structured carriers** (`DevVarLongStringArray`, and by the same
  mechanism `DevVarDoubleStringArray`, `DevEncoded`, every `DevVar*Array`
  sequence) — repo-id path, proven via `DbImportDevice`'s reply.
- **`DevState`** — a real IDL `enum`, `tk_enum` (kind 17), already inside the
  repo-id-eligible kind set since before this fix.

If a future live capture shows one of these arriving without a repo id too,
that is a new, separate finding — don't fold it into "the DevLong fix."

## Live proof

Against the real TangoTest device (`sys/tg_test/1`, discovered through
`DbImportDevice` at `127.0.0.1:10000`, connected at its own live endpoint):

```text
command_inout(DevVoid)              = Ok(DevVoid)
command_inout(DevLong, 12345)       = Ok(DevLong(12345))   # true echo, not a zero-coincidence
```

plus the pre-existing `DbImportDevice` round trip decoding a live
`DevVarLongStringArray` reply.

## Deferred (cppTango `DeviceData::get_type()` has more shape rules than this slice covers)

Not pursued now because nothing observed live needed them yet:

- Any TCKind cppTango treats as an alias-of-primitive-without-repo-id beyond
  the 12 handled here (none found in this session's captures).
- A generalized "classify by TypeCode shape" helper in `tango-cdr` mirroring
  `DeviceData::get_type()` in full (today's fix is 12 explicit match arms in
  the generator template, which is enough while the carrier set is closed and
  small — revisit only if it starts feeling repetitive across more decoders).
