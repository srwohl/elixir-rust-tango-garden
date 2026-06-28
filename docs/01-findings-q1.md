# Q1 — Can Erlang `ic` compile the current Tango IDL?

**Date:** 2026-06-27
**Answer:** **Yes.** `ic:gen/2` returns `ok` on the complete Tango 10.x IDL.

## Setup

| component | value |
|-----------|-------|
| IDL       | `vendor/tango-idl/include/tango.idl`, gitlab.com/tango-controls/tango-idl (used by cppTango **10.4.0**) |
| IDL size  | 1355 lines, **self-contained** (no `#include` / external preprocessor deps) |
| `ic`      | `erlang/corba` (corba bundle 5.2.2), built from source |
| runtime   | stock `erlang:26` Docker image (OTP 26, erts 14.2.5.15) |
| backends  | `erl_corba`, `erl_plain` |

## IDL feature inventory (what we threw at ic)

34 interfaces · 49 structs · **7 unions** (switch on enum) · 13 enums ·
50 typedefs · 37 sequences · 2 exceptions · **11 `any`** · 51 attributes ·
versioned interfaces `Device` … `Device_7` with inheritance.

## Result

### Finding 0 — `ic` is gone from modern OTP, but recoverable
The CORBA/IDL apps (`ic`, `orber`, `cos*`) were removed from mainline OTP in
release **23**. Ubuntu's `erlang` 25.3 has **no** `erlang-ic` package. The source
was moved to **`github.com/erlang/corba`** and still targets OTP ≥23.

### Finding 1 — `ic` builds cleanly on OTP 26
38/38 ic modules compile under OTP 26. Two non-obvious build requirements:
- `-include_lib("ic/src/ic.hrl")` only resolves if `ic` is an *application* on
  the lib path → set `ERL_LIBS=<vendor>/corba/lib`.
- The `COMPILERVSN` macro is normally injected by the OTP build → pass
  `{d,'COMPILERVSN',"..."}` to the compiler.

Without these, 9 modules fail with `epp include` + cascading `undefined_record` /
`undefined_function` errors. These are **config artifacts, not OTP
incompatibilities** — once supplied, everything compiles. No use of removed APIs
(e.g. `erlang:get_stacktrace/0`).

### Finding 2 — `ic:gen` succeeds on the full Tango IDL
- `erl_corba` backend → `ok`, **105 files**.
- `erl_plain` backend → `ok`, **18 files**.

No IDL construct broke the compiler. Specifically verified mappings:
- **`any`** → `tk_any` typecode (accepted, not rejected).
- **`union AttrValUnion switch(AttributeDataType)`** → full
  `{tk_union, ...}` typecode with discriminator enum + per-variant members
  (erl_corba), and `-record('Tango_AttrValUnion', {label, value})` (erl_plain).
- **structs** → records field-for-field (`Tango_TimeVal{tv_sec,tv_usec,tv_nsec}`,
  `Tango_DevFailed{'OE_ID', errors}`, `Tango_AttributeValue_5{...9 fields}`).
- **versioned interfaces** `Device`..`Device_7` and their inheritance all emit.

### Finding 3 — backend runtime coupling
- `erl_corba` output is **orber-bound**: 780 `corba:` calls, 699 `orber_ifr:`
  calls, `-include_lib("orber/include/corba.hrl")`. Faithful CORBA, needs the ORB.
- `erl_plain` output is **CORBA-free**: zero orber refs, pure Erlang records +
  stub modules. This is the more relevant target for a BEAM reimplementation.

### Finding 4 — `erl_plain` codegen bug (attribute accessors) — FIXED
As generated, the `erl_plain` interface stubs did **not** compile:

```
Tango_Device.erl:20: -export(['_get_name'/1, ...]).   %% exported arity 1
Tango_Device.erl:30: '_get_name'() ->                 %% defined arity 0
                         'Tango_Device_impl':'_get_name'().
```

Root cause is in `ic_plainbe.erl`: the export builder (`exp3/4`) emitted
attribute accessors as `{Get,1}`/`{Set,2}` — carrying an implicit object-ref arg
from the CORBA convention — while the body emitter (`emit_attr/4`) correctly
generates `_get_<a>/0` and `_set_<a>/1`. A consistent off-by-one; operations
were always fine.

**Fix:** `patches/0001-ic_plainbe-fix-attr-export-arity.patch` changes the export
arities to `{Get,0}`/`{Set,1}` to match the bodies. `scripts/run.sh` applies
patches to the vendored tree idempotently before building.

### Finding 5 — both backends compile under OTP 26 (both roads open)
Verified with `scripts/compile_generated.sh` (erlc over the whole output dir,
`ERL_LIBS` exposing the vendored orber/ic headers):

| backend     | files | erlc result |
|-------------|-------|-------------|
| `erl_corba` | 96 `.erl` | **96 compiled, 0 failed** (needs orber headers via ERL_LIBS) |
| `erl_plain` | 9 `.erl`  | **9 compiled, 0 failed** (after patch 0001) |

Notes:
- `erl_corba` compiles against orber's *headers*; running it needs the orber ORB
  application started — that's the next milestone for the CORBA road.
- `erl_plain` stubs delegate to a hand-written `Tango_<iface>_impl` module
  (e.g. `Tango_Device_impl`) that we must supply; the call compiles (Erlang only
  warns on unknown external modules). That impl is where a BEAM/Elixir
  reimplementation plugs in.

## Open threads → next questions
- **erl_corba runtime:** start orber, register the generated stubs, stand up a
  minimal server — does it actually serve?
- **erl_plain server:** write a `Tango_Device_impl` and exercise the stubs.
- Can we drive `ic` to dump just the parsed AST so we own the backend? (relevant
  to a clean-room Elixir mapping)
- Wire-protocol interop: does any of this talk to a live omniORB Tango device?
