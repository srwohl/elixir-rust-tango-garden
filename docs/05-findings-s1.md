# S1 — CDR marshalling in modern Elixir (two roads)

**Date:** 2026-06-27 · **Status:** 🟡 foundation built & validated; expanding type
coverage. First real **Elixir** code in the project (`tango_ex/`).

CDR is the one marshalling layer shared by *both* proven transports — GIOP/IIOP
(Q2) and ZMQ events (S8). So S1 is where the reusable core of any Tango-on-BEAM
implementation lives. We are building it two ways in parallel and validating both
against **real omniORB** golden bytes.

## The two roads (both working from Elixir)

- **Plain road** — `Tango.CDR`, a pure-Elixir CDR codec (no orber/CORBA dep).
  Little-endian encoder; byte-order-aware decoder. This is the likely production
  path: dependency-free, owns the bytes, idiomatic Elixir.
- **orber road** — call orber's `cdr_encode`/`cdrlib` from Elixir via a thin
  Erlang shim (`tango_ex/erl_shim/tango_orber_cdr.erl`). orber encodes
  **big-endian** (GIOP flag 0). Useful as a battle-tested oracle and for reuse.

Both are exercised in `mix test`; the orber-road test self-skips when orber isn't
on the path, so the plain suite runs standalone.

## Validation methodology (golden bytes from omniORB)

For each type we marshal a known value with **real omniORB** (`interop/zmq/
cdr_ref*.cpp`) and capture the hex as a golden fixture, then assert our codec
matches. Consistent, important finding across every type so far:

> Our bytes equal omniORB's on **every meaningful byte**; they differ *only* in
> CDR alignment-padding bytes, which each implementation fills differently
> (omniORB: uninitialised garbage; orber: `0x03`; us: `0x00`). The padding is
> skipped on decode, so this is semantically irrelevant — and we prove it by
> decoding omniORB's and orber's bytes back to identical values.

## Coverage so far

| type | IDL | golden | plain | orber |
|------|-----|--------|-------|-------|
| `ZmqCallInfo` | struct{long,ulong,string,seq<octet>,bool} | ✅ omniORB | ✅ enc+dec, LE/BE | ✅ enc (BE), cross-decode agrees |
| `DevVarDoubleArray` | sequence<double> | ✅ omniORB | ✅ enc+dec, LE/BE | — |

`Tango.CDR` primitives implemented: octet, boolean, short/ushort, long/ulong,
longlong/ulonglong, float, double, string, sequence<octet>, generic sequence,
sequence<double>; decoders are byte-order-parametric.

## Emerging API observations (not yet committed)

- **Tango types → Elixir structs.** `%Tango.CallInfo{}` with `encode/1`,
  `decode/2`. Clean, pattern-matchable, no CORBA leakage. This is promising for
  the eventual public API.
- **One codec, two transports.** The same `Tango.CDR` will serve GIOP bodies and
  ZMQ event bodies — the architecture needs a single marshalling module.
- **Backend-swappable.** Plain vs orber sit behind the same value types, so we
  can default to plain and fall back to orber for validation/parity checks.
- **Endianness is a decode concern, not an encode one.** We always encode LE;
  decoders take the wire's byte order. Matches how CDR/GIOP/ZMQ actually work.

## Dev loop
`scripts/mix.sh test` runs the suite in an `elixir:1.17.3-otp-26` container with
orber/ic + the shim on the path (and fixes file ownership after).

## Next within S1
- More carriers: `DevVarLongArray`, `DevVarStringArray` (seq<string>),
  `DevVarLongStringArray` (struct of two seqs), `DevVarDoubleStringArray`.
- The hard ones: `AttrValUnion` (15-way discriminated union) and `any` — these
  are the real test of the plain codec and gate S3 (attributes).
- Then wire a real event **data body** (`ZmqAttributeValue_5`) to close S8.
