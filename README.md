# tango-elixir

Research initiative: **can Elixir/Erlang serve as a reimplementation of the
Tango Controls C++ IDL / CORBA system?**

Tango Controls is built on CORBA. Its wire protocol and type system are defined
by a single large IDL file (`tango.idl`). A BEAM-based reimplementation would
need to interoperate with — or fully replace — the C++/omniORB stack while
honoring that IDL contract.

This repo is both the experiment harness **and** the running log of what we
discover, one research question at a time.

For a compact overview of the work, terms, results, and next steps, see
[ABSTRACT.md](ABSTRACT.md).

## Research questions

1. **Can Erlang `ic` compile the current Tango IDL?** → see
   [docs/01-findings-q1.md](docs/01-findings-q1.md). **Answer: YES.**
2. **Can Erlang `orber` interoperate with omniORB clients?** → see
   [docs/02-findings-q2.md](docs/02-findings-q2.md). **Answer: YES** — an omniORB
   C++ client invoked an orber server for both an Echo IDL and the real Tango
   `Device` interface (incl. a `DevState` enum on the wire).
3. Naming service + richer payloads (sequences/structs/unions/any); reverse
   direction (BEAM/plain client → real cppTango device). **Status: PARTIAL** —
   plain Elixir can call the live Tango Database on `localhost:10000`, including
   `command_inout("DbImportDevice", DevString)` and decoding the returned
   `Any<DevVarLongStringArray>`.
4. Is a CORBA-free reimplementation (plain Erlang/Elixir / custom GIOP) viable?
   **Status: increasingly plausible, not complete** — pure Elixir now covers
   enough GIOP/CDR/Any to perform real no-arg calls and one real Database command
   against cppTango without orber.

## Layout

| path | what |
|------|------|
| `vendor/tango-idl/`   | the real Tango IDL, cloned from gitlab.com/tango-controls/tango-idl (cppTango 10.x) |
| `vendor/corba/`       | `erlang/corba` — the ic + orber + cos* bundle removed from mainline OTP in release 23 |
| `scripts/run.sh`      | build `ic` from vendor and run `ic:gen` inside a stock `erlang:26` container |
| `scripts/build_and_gen.escript` | the actual build+generate logic |
| `generated/erl_corba/`| output of the CORBA backend (orber-bound) |
| `generated/erl_plain/`| output of the plain-Erlang backend (CORBA-free) |
| `scripts/build_orber.escript` | build orber from vendor and boot it (OTP 26) |
| `scripts/echo_server.escript` / `tango_server.escript` | orber servers for the interop tests |
| `idl/Echo.idl`, `interop/`  | interop probe: IDL, server impls, omniORB C++ clients |
| `logs/`               | captured run logs |
| `docs/`               | research log + per-question findings |

## How to reproduce

Requires only Docker (no host Erlang needed).

```bash
# CORBA server backend:
./scripts/run.sh vendor/tango-idl/include/tango.idl generated/erl_corba erl_corba
# CORBA-free plain Erlang backend:
./scripts/run.sh vendor/tango-idl/include/tango.idl generated/erl_plain  erl_plain
```

## TL;DR of findings so far

- `ic` is **not** in modern OTP (removed in release 23) — but its source lives on
  in `erlang/corba` and **compiles cleanly on OTP 26** (38/38 modules) once
  `ERL_LIBS` and the `COMPILERVSN` macro are supplied.
- `ic:gen("tango.idl", ...)` returns **`ok`** for the full Tango 10.x IDL on both
  the `erl_corba` (105 files) and `erl_plain` (18 files) backends. No IDL
  construct broke the compiler — unions, `any`, sequences, versioned interfaces,
  enums, and exceptions all map.
- **Both backends now compile under OTP 26** (both roads kept open):
  `erl_corba` 96/96 `.erl` (needs orber headers via `ERL_LIBS`), `erl_plain`
  9/9 `.erl` after a one-line backend fix
  (`patches/0001-ic_plainbe-fix-attr-export-arity.patch`, applied automatically
  by `run.sh`). The original `erl_plain` codegen exported attribute accessors at
  the wrong arity — an `ic` backend bug, not a Tango IDL issue. Verify with
  `./scripts/compile_generated.sh generated/erl_corba` (or `erl_plain`).
- Plain Elixir GIOP is no longer only theoretical: `Tango.DeviceProxy` can call
  live cppTango Database operations (`name`, `state`, `ping`, `DbImportDevice`)
  using raw TCP/GIOP + `Tango.CDR`, including minimal CORBA `Any`/TypeCode
  support for `DevString` and `DevVarLongStringArray`.
- With a live `sys/tg_test/1`, the plain road resolves the device through the
  Database and invokes real device commands: `DevString` round-trips a string and
  `DevVoid` maps to `nil`.
