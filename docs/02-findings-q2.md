# Q2 — Can Erlang orber interoperate with omniORB clients?

**Date:** 2026-06-27
**Answer:** **Yes.** An omniORB C++ client (the ORB cppTango/PyTango use) invoked
an Erlang **orber** server over IIOP/GIOP 1.1 — first with a trivial `Echo` IDL,
then with the **real Tango `Device` interface generated from `tango.idl`**.

## Setup

| component | value |
|-----------|-------|
| server | Erlang **orber** (corba bundle 5.2.2) built from source, OTP 26, `erlang:26` container, `--network host` |
| client | **omniORB C++** (omniidl `cxx` backend + `libomniORB4`/`libomniDynamic4`), host g++ 13, from the pixi env |
| rendezvous | stringified IOR written to a file (no naming service) |
| transport | IIOP on TCP 4001, GIOP **1.1** (orber default), IOR addr `127.0.1.1` |

## Result

### Finding 1 — orber builds AND boots on OTP 26
orber is 66 hand-written modules + 5 generated stub sets. Built loose (like ic)
under OTP 26: **99 modules compiled, 0 failed**, `orber:start` succeeded,
listening IIOP on 4001. Non-obvious build requirements (all in
`scripts/build_orber.escript`):
1. Generate CosNaming COSS stubs first, **ext before `cos_naming.idl`** — ext
   `#include`s cos_naming.idl and ic doesn't re-emit records for includes, so the
   wrong order leaves an empty `CosNaming.hrl`. (Mirrors orber's COSS Makefile.)
2. Generate orber's core IDL: `erlang.idl`→`oe_erlang`, `CORBA.idl`→`oe_CORBA`,
   `OrberIFR.idl` (+`{this,"Orber::IFR"}`)→`oe_OrberIFR`. orber:install calls into
   these (`oe_erlang:oe_register/0`).
3. Do **not** delete orber's hand-written `*_impl.erl` (e.g.
   `CosNaming_NamingContextExt_impl` holds the mnesia `install/2`). ic never
   overwrites an existing `_impl`, so they coexist with regeneration.
4. Point mnesia at an ephemeral dir so repeat runs get a clean schema.

### Finding 2 — Echo interop works
`DemoEcho::Echo::echoString` round-tripped: client sent a string, orber's
`DemoEcho_Echo_impl` echoed it back, client verified equality → `INTEROP OK`.

### Finding 3 — Tango `Device` interop works
omniORB client compiled from the **entire `tango.idl`** (231 KB `tango.hh`),
narrowed to `Tango::Device`, and called:
- `name()` (readonly string attr) → `"tango-elixir-test-device"`
- `state()` (readonly `DevState` attr) → `ON` — a **Tango enum across the wire**
- `ping()` (void op) → ok

Server side: `Tango_Device_impl` (4 hand-written callbacks) backing the
erl_corba-generated `Tango_Device` stub. → `TANGO INTEROP OK`.

### Notes / gotchas
- The Tango C++ stubs need `-lomniDynamic4` (the IDL's `any` pulls in `CORBA::Any`).
- omniidl names output after the **filename** (`tango.idl`→`tango.hh`/`tangoSK.cc`),
  not the module.
- We implemented only 3 Device operations; the rest of the large interface is
  unimplemented and would `undef` if called — fine for the interop proof.
- GIOP negotiated to 1.1 (orber's default ceiling). omniORB happily downgraded
  from its 1.2 default to match the IOR profile.

## How to reproduce
```bash
# build + boot orber (verifies it starts):
docker run --rm -v "$PWD":/work -w /work -e ERL_LIBS=/work/vendor/corba/lib \
  erlang:26 escript scripts/build_orber.escript

# Echo: start server (background), build+run omniORB client
docker run -d --name echo_orber --network host -v "$PWD":/work -w /work \
  -e ERL_LIBS=/work/vendor/corba/lib erlang:26 escript scripts/echo_server.escript
PIX=<pixi-env>; PATH=$PIX/bin:$PATH LD_LIBRARY_PATH=$PIX/lib \
  omniidl -bcxx -C interop/echo idl/Echo.idl
g++ -std=c++17 interop/echo/client.cc interop/echo/EchoSK.cc -Iinterop/echo \
  -I$PIX/include -L$PIX/lib -lomniORB4 -lomnithread -lpthread -Wl,-rpath,$PIX/lib \
  -o interop/echo/echo_client
LD_LIBRARY_PATH=$PIX/lib interop/echo/echo_client interop/echo/echo.ior

# Tango: same pattern with scripts/tango_server.escript + interop/tango/*,
#        link -lomniDynamic4, include "tango.hh".
```

## Open threads → next questions
- **Naming service interop:** publish into a CORBA Naming Service (orber's or
  omniNames) and resolve by name, as real Tango uses the TANGO DB.
- **Richer payloads:** round-trip `DevVarLongStringArray`, a struct, a `union`,
  and an `any` (`command_inout`) — does CDR marshalling match end-to-end?
- **Reverse direction:** Erlang orber *client* -> a real cppTango device server.
- **GIOP 1.2:** can orber be pushed to 1.2 to match modern omniORB defaults?
