# Research log

Chronological log of the discovery process. Newest entries at the bottom.

## 2026-06-27 — Session 1: Q1 "Can Erlang ic compile current Tango IDL?"

1. **Environment recon.** Empty project dir. Host has **no Erlang** installed
   (`erl`/`erlc` absent); `sudo` needs a password, so no `apt install`. Docker
   **is** available and working. `git` works; github + gitlab reachable.
2. **Located the real IDL.** No `tango.idl` on disk. cppTango trees on the host
   are **10.4.0** and pull the IDL from an external `tango-idl` package, so we
   cloned `gitlab.com/tango-controls/tango-idl` → `vendor/tango-idl`
   (`include/tango.idl`, 1355 lines, self-contained).
3. **Discovered `ic` is gone from modern OTP.** No `erlang-ic` apt package; the
   CORBA/IDL apps were removed from OTP in release 23.
   - First thought: vendor `lib/ic` from the OTP-22 git tag.
   - **Better source (user pointed it out):** `github.com/erlang/corba` — the
     maintained standalone bundle (ic + orber + cos*), targets OTP ≥23. Cloned to
     `vendor/corba`.
4. **Built ic on current Erlang.** Wrote `scripts/build_and_gen.escript`: generate
   the yecc parser, compile all `ic` modules, then run `ic:gen`. Ran inside a
   stock `erlang:26` container (current Erlang, freshly built ic — no old runtime).
   - First run: 29/38 modules compiled, 9 failed on `include_lib("ic/...")`.
     Root-caused to ic-not-on-lib-path + missing `COMPILERVSN` macro — **config,
     not OTP incompatibility.**
   - Fix: `ERL_LIBS=vendor/corba/lib` + `{d,'COMPILERVSN',...}`. → **38/38 compile.**
5. **Ran ic:gen on tango.idl.**
   - `erl_corba` → **ok, 105 files.** `erl_plain` → **ok, 18 files.**
   - Verified hard mappings: `any`→`tk_any`; union→typecode/`{label,value}` record;
     structs→records; `Device`..`Device_7` versioned interfaces all emit.
6. **Validated generated code compiles.** `erl_plain` is CORBA-free (no orber).
   But its **interface stubs fail to compile**: attribute accessors exported at
   arity 1, defined at arity 0 — a backend bug, not an IDL problem. Operations
   compile fine.

**Conclusion:** Q1 = **YES**, ic compiles the current Tango IDL. Caveats logged as
Findings 3 & 4 in `docs/01-findings-q1.md`.

### Session 1b — keep BOTH backends compilable
Goal: erl_plain *and* erl_corba must produce buildable code so both roads stay
open for the next phase.
7. **erl_corba compiles as-is.** With `ERL_LIBS=vendor/corba/lib` the generated
   stubs' `-include_lib("orber/...")` resolves → **96/96 `.erl` compile, 0 fail.**
8. **Fixed the erl_plain bug.** Traced it to `ic_plainbe.erl` `exp3/4` exporting
   attribute accessors at arity 1/2 while bodies are 0/1. Patched export arities
   to match (`patches/0001-...patch`), made `run.sh` apply patches idempotently.
   Regenerated → **9/9 `.erl` compile, 0 fail.**
9. Added `scripts/compile_generated.sh` as a reusable compile-verifier for any
   backend output. Both backends now green (Finding 5).

**State:** both roads open and verified. Next phase = make them *run*: stand up
orber for the CORBA stubs; write a `Tango_Device_impl` for the plain stubs.

## 2026-06-27 — Session 2: Q2 "Can orber interoperate with omniORB clients?"

Prereqs confirmed: Docker works; pixi env has omniORB C++ (omniidl cxx +
libomniORB4/omniDynamic4) though no omniORBpy → client is **C++**; `erlang:26`
image has mnesia/ssl/inets/crypto. Decisions: IOR-file rendezvous, `--network host`.

1. **Built orber on OTP 26.** Iterated `scripts/build_orber.escript` through four
   real blockers (see Q2 Finding 1): CosNaming gen order, orber core IDL
   (oe_erlang/oe_CORBA/oe_OrberIFR), not clobbering hand-written `_impl`s,
   ephemeral mnesia dir. End state: **99 modules compile, orber boots, IIOP 4001,
   GIOP 1.1.**
2. **Echo interop.** `idl/Echo.idl` + `DemoEcho_Echo_impl` served by orber
   (`scripts/echo_server.escript`), omniORB C++ client (`interop/echo/`) →
   `INTEROP OK`.
3. **Tango interop.** erl_corba Tango stubs + `Tango_Device_impl` (3 ops) served
   by orber (`scripts/tango_server.escript`); omniORB client built from the whole
   `tango.idl` called `name()`/`state()`/`ping()` → **TANGO INTEROP OK** (Tango
   `DevState` enum crossed the wire). Needed `-lomniDynamic4` for the IDL's `any`.

**Conclusion:** Q2 = **YES**. omniORB ↔ orber interop proven for both Echo and the
real Tango Device interface. Details + reproduction in `docs/02-findings-q2.md`.
Next: naming service, richer payloads (sequences/structs/unions/any), and the
reverse direction (orber client -> real cppTango device).

## 2026-06-27 — Session 3: map the surfaces before designing the API

Strategic pivot: rather than rush to an API, inventory **all** of Tango's
surfaces and resolve each to proven/partial/open first. Extracted the real
structure from `tango.idl` (7 Device interfaces, 46 structs, 3 unions, 11 enums,
48 typedefs, 16 DevVar*Array carriers; ZMQ events live outside the IDL) and wrote
**`docs/03-surfaces-map.md`** — 12 surfaces (S1 type/CDR data plane … S12 GIOP),
each with status, discovery question, and a dependency-ordered resolution plan.
Key realizations logged there: events are a separate **ZMQ** transport (not
CORBA), and connectivity really means the **Tango Database** device + naming, not
raw IORs. Recommended next surface: **S1 — richer-payload CDR marshalling**, which
gates command_inout/attributes/pipes.

### Session 3b — S8 (ZMQ events) discovery (user picked this surface)
Reverse-engineered the Tango ZMQ event wire format from cppTango source and wrote
**`docs/04-findings-s8.md`**. Authoritative facts: events use two ZMQ PUB sockets
(heartbeat + event); an **event is 4 frames** [topic, 1-byte endian, CDR
ZmqCallInfo, CDR data], **heartbeat is 3 frames** [topic, endian, CDR
ZmqCallInfo]. `ZmqCallInfo.version = ZMQ_EVENT_PROT_VERSION = 1`. The body is
standard CORBA CDR (cppTango's custom unmarshaller is just a zero-copy opt), so
orber's `cdr_encode` should be byte-compatible. Subscription is the admin command
`ZmqEventSubscriptionChange` (defer to S10; use a known endpoint for the isolated
test). Tooling all present: C++ libzmq + headers (faithful peer), pure-Erlang
**chumak** (vendorable, no NIF), orber CDR codec + generated `Tango_ZmqCallInfo`
typecode. Next: run the transport experiment (Erlang PUB ⇄ C++ SUB) proving
ZmqCallInfo round-trips under the 4-frame layout.

### Session 3c — S8 transport experiment: PASSED
Vendored chumak (`vendor/chumak`, 27 modules, builds clean on OTP 26, no NIF).
Captured the authoritative omniORB CDR bytes for a known `ZmqCallInfo`
(`interop/zmq/cdr_ref`). Hand-rolled the matching little-endian CDR in
`scripts/zmq_pub.escript` (chumak PUB, 3-frame `[topic, endian, CDR]`), built a
C++ libzmq SUB (`interop/zmq/sub.cpp`) that decodes with **real omniORB**. Live
run: **ZMQ EVENT INTEROP OK** — all ZmqCallInfo fields correct across BEAM→C++.
Erlang CDR == omniORB reference on every meaningful byte (differ only in
uninitialized alignment padding). Conclusion: S8 transport + CDR byte-compat
proven from the BEAM. Remaining S8 work: real data body, subscription (S10),
reverse direction. See `docs/04-findings-s8.md`.

## 2026-06-27 — Session 4: S1 marshalling in modern Elixir (both roads)

First real Elixir code. Scaffolded `tango_ex/` (mix, Elixir 1.17.3 / OTP 26 to
match our orber build). Built `Tango.CDR` — a pure-Elixir CDR codec (the "plain"
road) — plus an Erlang shim (`erl_shim/tango_orber_cdr.erl`) exposing orber's
`cdr_encode` (the "orber" road). Validation method: marshal known values with
**real omniORB** (`interop/zmq/cdr_ref*.cpp`) and assert our bytes match.
Findings: plain codec (LE) and orber (BE) both equal omniORB on every meaningful
byte, differing only in alignment-padding fill (omniORB garbage / orber 0x03 /
us 0x00) — semantically irrelevant; we decode each other's bytes to identical
values. Coverage: `ZmqCallInfo` (struct) + `DevVarDoubleArray` (seq<double>),
10 ExUnit tests green via `scripts/mix.sh test`. Emerging API: Tango types →
Elixir structs with encode/decode; one codec serves both transports; plain vs
orber are swappable behind the value types. See `docs/05-findings-s1.md`. Next:
remaining DevVar* carriers, then `AttrValUnion`/`any` (gate S3).

## 2026-06-27 — Session 5: north star = `Tango.DeviceProxy`; M0 IOR parsing

User set the goal: work down to a prototype DeviceProxy (the client handle).
Reframe: DeviceProxy is Elixir-as-CLIENT — the reverse of Q2's server work — so
the new core unknown is Elixir as a CORBA/GIOP client. Wrote
`docs/06-toward-deviceproxy.md` (milestone ladder M0→M4, client-side surface map,
two transport roads, API sketch). Took **M0**: `Tango.IOR.parse/1` decodes a
stringified IOR (CDR encapsulations, nested IIOP profile) on top of `Tango.CDR`,
validated against the **real Tango IOR from Q2** — extracts type_id
`IDL:Tango/Device:1.0`, host 127.0.1.1, port 4001, version {1,1}, object_key
("ORBER…Tango_Device"). `Tango.DeviceProxy.new_from_ior/1` builds a proxy that
knows its endpoint. Added `dec_ushort` to the codec. 13 ExUnit tests green. Next
(M1): first client call — `ping`/`name` against the orber Device server, orber
road then plain GIOP.

## 2026-06-27 — Session 6: M1 plain-GIOP first calls against live tangodb

Moved `DeviceProxy` from endpoint-only to first working calls. Added
`Tango.DeviceProxy.new/2`, `new_from_corbaloc/2`, `connect/2`, `close/1`,
`ping/2`, `name/2`, and `state/2`, using the existing plain `Tango.GIOP`
transport. `new/2` now supports IORs, corbalocs, and the Database device via
`:tango_host`/`TANGO_HOST`. A normal ExUnit loopback server validates the GIOP
Request/Reply path without needing external services. Also smoke-tested the real
cppTango Database on the host with
`Tango.DeviceProxy.new("sys/database/2", tango_host: "localhost:10000")`:
`name -> "sys/database/2"`, `state -> :ON`, `ping -> :ok`. 18 ExUnit tests
green. Next: decide whether M2 starts with Database `command_inout` name
resolution or a small direct device call requiring `any`/union CDR support.

## 2026-06-27 — Session 7: Database command_inout and first Any slice

Took the Database `command_inout` path. Live PyTango discovery corrected the
target command: single-device import is `DbImportDevice`, not the nonexistent
`DbGetDeviceExported`; it takes `DevString` and returns `DevVarLongStringArray`.
Added minimal CORBA `Any`/TypeCode support in `Tango.CDR` for `DevString`,
`sequence<long>`, `sequence<string>`, and `DevVarLongStringArray`. Wired
`Tango.DeviceProxy.command_inout/3` over plain GIOP and added
`Tango.DeviceProxy.import_device/2`; `new/2` now resolves arbitrary names through
the Database and returns `{:device_not_exported, name, raw}` when DB says the
device is defined but not exported. Live smoke against `localhost:10000`:
`DbImportDevice("sys/database/2")` returned an exported IOR; `sys/tg_test/1`
returned `lvalue [0,0]` and `svalue ["sys/tg_test/1","nada",...]`, so the code
correctly reports it unexported. 21 ExUnit tests green.

## 2026-06-27 — Session 8: full Database-resolved test-device proxy

User started the TangoTest device. The plain road now completes the full client
path: `Tango.DeviceProxy.new("sys/tg_test/1", tango_host: "localhost:10000")`
asks the Database via `DbImportDevice`, parses the returned IOR
(`IDL:Tango/Device_5:1.0`, IIOP 1.2 profile), connects to the exported device,
and successfully invokes `name`, `state`, `ping`, `command_inout("DevString",
"hello from elixir")`, and `command_inout("DevVoid", nil)`. Added `tk_null` /
DevVoid Any support. 22 ExUnit tests green. Next: broaden `Any` to numeric and
array carriers, then attack `read_attribute`/`AttrValUnion`.

## 2026-06-27 — Session 9: broadened CORBA Any carriers

Started abstract next step 1. Expanded `Tango.CDR` TypeCode/Any support for
Tango aliases and carriers: `DevBoolean`, `DevShort`, `DevLong`, `DevFloat`,
`DevDouble`, `DevString`, `DevVarStringArray`, `DevVarLongArray`,
`DevVarDoubleArray`, `DevVarCharArray`, `DevVarLongStringArray`, and
`DevEncoded`. `Tango.DeviceProxy.command_inout/4` now keeps the old shorthand
(`nil` = `DevVoid`, binary = `DevString`) and accepts explicit typed tuples such
as `{:dev_long, 1}` and `{:dev_var_double_array, [1.0, 2.0]}`.

Important wire fix: GIOP/CDR alignment for 8-byte values must use the full
message origin, including the 12-byte GIOP header. This was invisible for
4-byte-aligned values but broke `DevDouble`/`DevVarDoubleArray` against the live
device. Added offset-aware CDR fragment encoding and had `GIOP.invoke/6` return
reply bodies with header-origin offsets preserved.

Validation: 25 ExUnit tests green via `scripts/mix.sh test`. Live smoke against
`sys/tg_test/1` on `localhost:10000` round-tripped `DevVoid`, `DevString`,
`DevBoolean`, `DevShort`, `DevLong`, `DevFloat`, `DevDouble`,
`DevVarStringArray`, `DevVarLongArray`, `DevVarDoubleArray`, and
`DevVarCharArray`. `DevEncoded` currently returns `:user_exception` from the
device, which makes `DevFailed` decoding the natural next step.

## 2026-06-27 — Session 10: DevFailed user-exception decoding

Implemented abstract next step 2 for the common Tango error path. Added
`Tango.DevError` and `Tango.DevFailed` structs and CDR support for decoding a
CORBA user-exception body: repository id string followed by the `DevErrorList`
member for `IDL:Tango/DevFailed:1.0`. `DeviceProxy` now turns GIOP
`user_exception` replies into `{:error, %Tango.DevFailed{...}}` instead of
`{:error, {:giop_reply, :user_exception}}`.

Validation: 28 ExUnit tests green via `scripts/mix.sh test`, including direct
CDR exception decoding and a loopback GIOP `command_inout` user-exception reply.
Live smoke against `sys/tg_test/1` on `localhost:10000`: both `DevEncoded` and a
made-up command now return structured `%Tango.DevFailed{}` data. The live reason
was `API_CommandNotFound`, severity `:ERR`, with the cppTango origin string from
`DeviceClass::command_handler`. Remaining exception work: `MultiDevFailed`,
system-exception body decoding, and better propagation once attribute writes
enter the surface.

## 2026-06-27 — Session 11: first read_attribute over Device_5

Implemented abstract next step 3 for scalar attributes. Added CDR support for
`Device_5::read_attributes_5`: request args (`DevVarStringArray`, `DevSource`,
minimal `ClntIdent` using the `CPP` branch) and response decoding for
`AttributeValueList_5`. The decoder now reads `AttributeValue_5`, `TimeVal`,
`AttributeDim`, `AttrQuality`, `AttrDataFormat`, per-attribute `DevErrorList`,
and the major `AttrValUnion` branches.

`Tango.DeviceProxy.read_attribute/3` now calls `read_attributes_5` with source
`DEV`. By default it returns the read value sliced according to `r_dim`, so
read-with-write scalar attributes do not expose the trailing write value.
`metadata: true` returns the full decoded `AttributeValue_5` map.

Validation: 30 ExUnit tests green via `scripts/mix.sh test`, including an
8-byte-aligned loopback `AttributeValue_5` double-scalar reply. Live smoke
against `sys/tg_test/1` on `localhost:10000` succeeded for `double_scalar`,
`long_scalar`, `string_scalar`, and `boolean_scalar`, returning plain Elixir
values. Metadata for `double_scalar` included `quality: :ATTR_VALID`, a `TimeVal`
map, `r_dim %{dim_x: 1, dim_y: 0}`, `w_dim %{dim_x: 1, dim_y: 0}`, and the raw
union `%{type: :ATT_DOUBLE, value: [read_value, 0.0]}`.

## 2026-06-27 — Session 12: friendlier exceptions and DevEncoded coverage

Improved the `DevFailed` surface. `Tango.DevError.message/1` and
`Exception.message(%Tango.DevFailed{})` now produce a concise headline such as
`API_CommandNotFound: Command throw_exception not found`, while preserving the
full structured error list. Decoded `DevFailed` structs also populate their
`message` field for easier raw inspection.

Added `DeviceProxy.command_list/2` over `command_list_query_2` plus CDR decoding
for `DevCmdInfo_2` lists. Live query against `sys/tg_test/1` on
`localhost:10000` returned 30 commands; this TangoTest instance exposes the
normal scalar/array echo commands and crash/admin commands, but no
`throw_exception` or `DevEncoded` command. Calling `throw_exception` therefore
correctly returns structured `API_CommandNotFound` rather than a command-specific
test exception.

For `DevEncoded`, command `Any<DevEncoded>` was already covered by local and
loopback tests, but the live device has no matching command. Added the missing
`AttrValUnion` encoder branch and a round-trip test for
`AttributeValue_5` carrying `ATT_ENCODED`, so both command `Any` and attribute
union paths are covered in the protocol layer. 32 ExUnit tests green.

## 2026-06-27 — Session 13: write_attribute + MultiDevFailed

Added the attribute **write** direction, the symmetric counterpart to Session
11's read path. The write carrier is `AttributeValue_4` (identical to `_5` minus
the `data_type` field): `Device_4::write_attributes_4` takes
`AttributeValueList_4` + `ClntIdent` and raises `DevFailed`/`MultiDevFailed`.
Added `Tango.CDR.enc_attribute_value_4(_seq)` and
`Tango.DeviceProxy.write_attribute/4` + `write_attributes_4/3`. Values use the
same explicit typed-tuple style as `command_inout` (`{:dev_double, 42.5}`,
`{:dev_var_double_array, [...]}`); `write_attribute` infers `data_format`
(SCALAR/SPECTRUM) and `w_dim` from the value.

Implementing writes naturally surfaced the **`MultiDevFailed`** exception (the
batch-write error path, listed as remaining work in earlier sessions). Added
`Tango.MultiDevFailed` plus CDR for `NamedDevError`/`NamedDevErrorList`, and
wired `IDL:Tango/MultiDevFailed:1.0` into `dec_user_exception`.

Validation: 35 ExUnit tests green via `scripts/mix.sh test` (loopback scalar +
spectrum writes decoded server-side; `MultiDevFailed` CDR round-trip). Live smoke
against `sys/tg_test/1` on `localhost:10000`: scalar writes (`double_scalar`,
`long_scalar`, `string_scalar`) returned `:ok`, `string_scalar` and
`double_spectrum` round-tripped the exact written values, and writing a wrong
type to `double_scalar` returned a structured `%Tango.MultiDevFailed{}` with the
real cppTango `API_IncompatibleAttrDataType` error from
`WAttribute::check_written_value()`. Next: spectrum/image read coverage,
`write_read_attributes`, and interface-version selection.

## 2026-06-27 — Session 14: M4 events, slice 1 (CORBA subscription handshake)

User picked **M4 events** as next. Took the CORBA half: get the ZMQ rendezvous a
client needs before it can SUB. Pinned the exact contract from cppTango source on
the host (`DServer_event.cpp::zmq_event_subscription_change`,
`DServer_poll.cpp::add_obj_polling`): `ZmqEventSubscriptionChange` takes
`DevVarStringArray [dev, attr, "subscribe", event, client_lib_ver]` and returns
`DevVarLongStringArray` with `lvalue=[tango_lib, idl, sub_hwm, rate, ivl,
zmq_release]` and `svalue=[heartbeat_ep, event_ep, <alt pairs...>, event_topic,
channel_name]`.

Added (all reusing the proven plain-GIOP `command_inout`/`Any` machinery):
`Tango.DeviceProxy.adm_name/2` (`_get_adm_name` accessor), `admin_proxy/2`
(adm_name → DB resolve), `zmq_event_subscription_change/5`, `subscribe_event/4`
returning a new `%Tango.EventSubscription{}` (endpoints/topic/alternates parsed),
and `poll_attribute/4` over the admin `AddObjPolling` command (idempotent on
`API_AlreadyPolled`). Needed one new CDR clause: `DevVarLongStringArray` as Any
**input**.

Validation: 40 ExUnit tests green (3 `EventSubscription.from_reply` unit tests
incl. alternate-pair parsing; loopback `adm_name` and full
`zmq_event_subscription_change` argin/reply). Live against `sys/tg_test/1` @
`localhost:10000`, entirely from the BEAM: `adm_name -> dserver/TangoTest/test`;
before polling, subscribe correctly decoded the real
`API_AttributePollingNotStarted` `DevFailed`; after `poll_attribute("double_scalar",
1000) -> :ok`, `subscribe_event(.., "periodic")` returned live endpoints
(`event_endpoint tcp://192.168.1.48:46049`, `event_topic
tango://127.0.0.1:10000/sys/tg_test/1/double_scalar.idl5_periodic`) plus
per-interface alternate pairs. Next (slice 2): chumak SUB connects to
`event_endpoint`, filters on `event_topic`, receives the 4-frame event, and
decodes the `ZmqAttributeValue_5` body (S8 already proved ZmqCallInfo + transport).

## 2026-06-27 — Session 15: M4 events, slices 2+3 — live event received on BEAM

Closed the loop: a BEAM process now SUBs to a live cppTango device and decodes
real attribute events. Wired the vendored **chumak** onto the mix code path
(`scripts/mix.sh` ebin + a runtime `CHUMAK_EBIN` `Code.append_path`, because mix
does not honor `ERL_FLAGS -pa`). New `Tango.Event`: `decode/1` for the multipart
frames (4-frame event / 3-frame heartbeat) and `receive_one/2` (chumak SUB
connect + topic filter + timeout via Task).

`ZmqAttributeValue_5` has the exact field order of `AttributeValue_5`, so the body
reuses `dec_attribute_value_5/3`. **Wire correction discovered live:** the running
device (cppTango 9.4.2) prefixes the data frame with **one** `0xDEC0DEC0` padding
word (not two as newer source shows) and CDR-aligns the body as if the struct
starts at offset 8. `Tango.Event` now strips the padding word(s) (endian-aware)
and re-bases the struct to offset 8 before decoding, robust to 1+ words and both
byte orders.

Validation: 43 ExUnit tests green (3 new `Tango.Event.decode` tests: 4-frame
scalar event, 3-frame heartbeat, exception event → `DevFailed`; built from the
real one-word-padding wire layout). Live, end-to-end, from the BEAM in a
container (`--network host`; NAT was *not* a blocker since SUB connects outbound):
`poll_attribute` → `subscribe_event("double_scalar", "periodic")` → `receive_one`
decoded a real periodic event — `value=-5.179...` (read), full `AttributeValue_5`
carrying our earlier written `42.5`, `quality :ATTR_VALID`, timestamp, and dims.

**M4 complete.** BEAM is now a full Tango client: resolve, call, command_inout,
read/write attributes, DevFailed/MultiDevFailed, and ZMQ events end-to-end.
Remaining polish: heartbeat-channel subscription, event streaming (loop/GenServer
vs one-shot), spectrum/image events, and unsubscribe.

## 2026-06-27 — Session 16: interface-version dispatch (the "complex wire" worry)

After the live event work raised the question of whether handling multiple Tango
versions needs a complex wire system, established the opposite design principle:
versions are **announced** (IOR type_id, DbImportDevice reply, subscription reply),
not guessed, so dispatch is a few `case` arms over a shared CDR data plane — and
self-describing parsing (e.g. stripping N `0xDEC0DEC0` words, TypeCode-tagged
`Any`) avoids version branches entirely where the wire allows.

Implemented the first thin slice of that: `DeviceProxy` now derives `idl_version`
from the `type_id` (`IDL:Tango/Device_5:1.0` -> 5; base `Device` -> 1; unknown ->
default 5) and exposes `idl_version/1`. New `read_attributes/3` dispatches to
`read_attributes_5` (Device_5+) or `read_attributes_4` (Device_4); older raises
`{:unsupported_idl_version, v}`. Added `Tango.CDR.dec_attribute_value_4(_seq)`
(= AttributeValue_5 minus the `data_type` field) and shared the identical
request encoding between the two read ops. YAGNI on `_3`/`_2` until a real older
device appears.

Validation: 45 ExUnit tests green (type_id->version parsing across Device_5/_4/
base/none; loopback `read_attributes_4` dispatch decoding an AttributeValue_4
reply). Live against `sys/tg_test/1`: `type_id IDL:Tango/Device_5:1.0` ->
`idl_version 5` -> `read_attribute` dispatches to `read_attributes_5` and returns
a value, so existing Device_5 behavior is unchanged.

## 2026-06-27 — Session 17: server side begins — `Tango.DeviceServer` MS0

User set the next phase: we have the client, now build the server — a real
`DeviceServer`/`DeviceImpl`-style abstraction, on the plain GIOP road (not orber).
Wrote `docs/07-toward-deviceserver.md` (server surface map S2..S12, milestone
ladder MS0..MS4) and took MS0.

The server is the mirror of the client and reuses the whole CDR/GIOP stack in
reverse. Added GIOP server functions `Tango.GIOP.parse_request/2` (mirrors the
loopback test helper: re-bases args behind a 12-byte placeholder for alignment)
and `encode_reply/3` (status + a return-encoding fun, aligned via
`CDR.encode_at(12, …)`). New `Tango.Device` behaviour (init/name/dev_state/
status — the DeviceImpl analogue) and `Tango.DeviceServer` GenServer: listens,
spawns an acceptor + per-connection processes, parses each Request, and
dispatches `ping`/`_get_name`/`_get_state`/`_get_status` to the device module;
wrong object key -> `OBJECT_NOT_EXIST`, unknown op -> `BAD_OPERATION` system
exceptions (added `CDR.enc_system_exception`). Factored the `DevState` enum into a
shared `Tango.DevState` (client + server) and added a client `DeviceProxy.status/2`.

Validation: 48 ExUnit tests green. The headline proof: our own
`Tango.DeviceProxy` connects over a real socket via
`corbaloc:iiop:127.0.0.1:<port>/elixir/dev` and round-trips `ping`,
`name -> "sys/elixir/1"`, `state -> :RUNNING`, `status` against our
`Tango.DeviceServer` — both pure Elixir, no orber. Wrong key and unsupported op
both return the expected system exceptions. Next (MS1): `command_inout` dispatch
into device command callbacks, then attributes (MS2), then IOR + GIOP 1.2 so a
stock omniORB/PyTango client can call us (MS3).

## 2026-06-27 — Session 18: IOR generation (the prerequisite under DB registration)

User's insight: reaching stock-client interop needs Database registration, so
that should drive the next milestone. Refined the sequencing: registration means
*exporting an IOR*, so **IOR generation is the atomic prerequisite** — and it also
de-risks interop independently (an omniORB client can `string_to_object(ior)` and
call us with no DB). Key trick: advertise **IIOP 1.0** in the generated IOR so a
stock omniORB client negotiates GIOP 1.0 (which our server already speaks),
likely sidestepping GIOP 1.2 server parsing for first interop.

Implemented `Tango.IOR.build/5` + `encode/1` (the inverse of the existing
`parse/1`: little-endian IOR encapsulation + nested IIOP 1.0 profile
encapsulation, alignment-correct), and `Tango.DeviceServer.ior/2` so a running
server advertises itself (stores host/type_id; `:ior_info` call).

Validation: 50 ExUnit tests green. `IOR.encode |> IOR.parse` round-trips
type_id/host/port/version/object_key; and the headline: the server's own
generated IOR (`DeviceServer.ior/2`) is parsed by `DeviceProxy.new_from_ior` and
drives `ping`/`name`/`state` end-to-end (type_id -> idl_version 5, version {1,0}).
Next (MS4, the user's target): Database registration — our server calls the live
DB via `command_inout` (`DbAddDevice`/`DbAddServer` then `DbExportDevice` with our
IOR), then a stock PyTango `DeviceProxy("sys/elixir/1")` resolves the name to our
Elixir server.

## 2026-06-27 — Session 19: MS4 — Database registration, proven against the real DB

Pinned the DB command arg shapes from cppTango `Database.cpp`: `DbAddDevice` =
`DevVarStringArray[server, name, class]`, `DbExportDevice` =
`[name, ior, host, pid, version]`, `DbDeleteDevice` = `DevString name`. Added
`Tango.DeviceServer.registration_payloads/2` (pure builder of the two commands +
the IOR, unit-testable), `register/2` (runs both via our own client
`command_inout` against `sys/database/2`), and `unregister/2`. `:ior_info` now
carries the device name.

Validation: 51 ExUnit tests green (pure `registration_payloads` builds the right
`DbAddDevice`/`DbExportDevice` args and an IOR that parses back to host/port/key).
Live, fully from the BEAM (`--network host`): our `Tango.DeviceServer` started,
`register(... tango_host: localhost:10000 ...) -> :ok` (DbAddDevice +
DbExportDevice on the real cppTango DB); our client then did
`new("sys/elixir/1", tango_host: localhost:10000)` which resolved the name
**through the real Database** (DbImportDevice) to our exported IOR
(127.0.0.1:<port>, idl 5) and successfully called `ping`/`name`/`state`/`status`
on our own server; `unregister -> :ok` left the DB clean.

So a pure-Elixir Tango device server can now self-register in a real cppTango
Database and be resolved by name. Remaining for stock-client (PyTango/cppTango)
name-based interop: serve the ops a stock `DeviceProxy` calls on construction
(`info`, attribute config) — overlaps MS1 (`command_inout`) / MS2 (attributes).
The Q2 omniORB C++ harness via `string_to_object(ior)` can also confirm the
IIOP-1.0 interop path directly.

## 2026-06-27 — Session 20: MS1 — server-side `command_inout` dispatch

The server now serves commands. Added an optional `Tango.Device.command_inout/3`
callback: `argin` is the decoded `Any` value, return `{:ok, argout, new_state}`
(argout is anything `enc_any` takes; bare binary = DevString, nil = DevVoid) or
`{:error, %DevFailed{}, new_state}`. `Tango.DeviceServer` decodes
`[string command, any argin]` from the request, calls the callback (updating the
held device state), and encodes the reply `Any`; an error or a device without the
callback yields a GIOP user exception (`API_CommandNotFound`).

Validation: 52 ExUnit tests green. The DeviceServer tests run our real
`Tango.DeviceProxy` against our `Tango.DeviceServer` over actual TCP, so this is
wire-validated: `command_inout(dev, "Echo", "hi") -> {:ok, "hi"}`, stateful
`Increment` returns `1` then `2` (device state persists in the GenServer across
the per-call connections), and `command_inout(dev, "NoSuchCommand", nil) ->
{:error, %Tango.DevFailed{reason: "API_CommandNotFound"}}`. Next: MS2 attributes
(`read_attributes_*`/`write_attributes_*` serving `AttrValUnion`), which together
with this should let a stock PyTango `DeviceProxy` construct against us.

## 2026-06-27 — Session 21: stock-client connect path (Jive) + run harness

Added `scripts/run_device_server.exs` so the server runs as a long-lived instance
(env-configurable: DEV_NAME, OBJECT_KEY, BIND_IP, PORT, ADVERTISE_HOST, IOR_FILE,
TANGO_HOST for DB registration). User pointed Jive (JTango) at the registered
`sys/elixir/1`: the Database-backed **Device Info panel was correct** (server,
exported, IIOP 1.0, host/port — registration confirmed by a stock tool), but
*connecting* to the running device failed with `org.omg.CORBA.BAD_OPERATION ->
TangoApi_CANNOT_IMPORT_DEVICE` at `Connection.build_connection`. Diagnosis: a
clean BAD_OPERATION (not a parse error / dropped conn) means GIOP 1.0 negotiation
from our IIOP-1.0 IOR worked, and the client invoked an operation we didn't serve
during connect — for a Java ORB, the CORBA `_is_a` during `_narrow` (and `info`).

Implemented the stock-ORB connect-path operations in `Tango.DeviceServer`:
`_is_a` (true for our type_id / base Device / CORBA Object), `_non_existent`
(false), `Device::info` (DevInfo from server config), and `_get_adm_name`; plus
op tracing (`TANGO_TRACE=1` -> logs `[tango] op=...`). Added `DeviceProxy.info/2`.
54 ExUnit tests green (info round-trip; `_is_a` true/false and `_non_existent`
exercised over real GIOP). Awaiting a Jive reconnect to confirm build_connection
now succeeds; the admin-device-backed panels (Polling Status, events) still need
the admin device (later milestone).

### Session 21b — Jive reconnect confirmed the device connects
User reconnected Jive: the `sys/elixir/1` import error was gone (the device now
connects from a stock Java Tango client). The only remaining error was for
`dserver/ElixirServer/test` — `TangoApi_DEVICE_NOT_EXPORTED` — i.e. the admin
device, which we hadn't built (NOT a NAT/docker issue: that error is a Database
metadata answer, and the main device connected fine over the same 127.0.0.1 path).

## 2026-06-27 — Session 22: MS5 (start) — the `dserver` admin device

Refactored `Tango.DeviceServer` from one object to a **multi-object** model
(`objects: %{object_key => %{name, type_id, dev_class, mod, state}}`; dispatch
looks up the object by `req.object_key`, command state updates are per-object).
Auto-creates the built-in `Tango.AdminDevice` (`dserver/<Server>/<instance>`,
class `DServer`, object_key `dserver`) unless `admin: false`. The admin device
answers identity ops + minimal admin commands (`DevPollStatus` -> empty,
`QueryDevice`/`QueryClass`). `register/2`/`unregister/2` now loop over all objects
(main + admin), each with its own class.

Validation: 55 ExUnit tests green (admin device served as a second object:
ping/name/state + `DevPollStatus`/`QueryDevice`). Live against the real DB:
`register` exported both `sys/elixir/1` and `dserver/ElixirServer/test`; our client
resolved **both by name through the real Database** (same host:port, keys
`elixir/dev` and `dserver`) and pinged them; cleaned up with `DbDeleteDevice`.
So Jive's Polling Status panel should now find and connect to the admin device.
Remaining admin work: serving `ZmqEventSubscriptionChange` (server-side events)
and richer polling/admin commands.

## 2026-06-27 — Session 23: MS2 — server commands + attribute read/write

Added the server-side command/attribute surface, reusing the CDR codecs built for
the client (`enc_dev_cmd_info_2_seq`, `enc_attribute_value_5_seq`,
`dec_attribute_value_4_seq`, `enc_multi_dev_failed_exception`). `Tango.Device`
gained optional `commands/1`, `attributes/1` (spec maps with a `data_type` atom),
`read_attribute/2`, `write_attribute/3`. `Tango.DeviceServer` now serves:
`command_list_query_2` + `command_query_2` (device-declared), `read_attributes_5`
(builds `AttributeValue_5` from the spec's `data_type` + read value; unknown attrs
-> `ATTR_INVALID` + `DevErrorList`), and `write_attributes_4` (decodes
`AttributeValue_4`, dispatches `write_attribute`, raises `MultiDevFailed` on
error). Default advertised type_id switched to `IDL:Tango/Device_5:1.0` so stock
clients use the modern `_5` interface our codecs already speak; `_is_a` now true
through Device_5.

Validation: 59 ExUnit tests green. Beautiful symmetry — our own client's
`command_list`, `read_attribute`, and `write_attribute` now drive our own server:
`command_list -> ["Echo","Increment"]`; `read_attribute("double_scalar") -> 1.5`,
`write_attribute(.., {:dev_double, 7.25})` then read back `7.25`; unknown-attr read
-> `ATTR_INVALID`/`API_AttrNotFound`; unknown-attr write -> `%MultiDevFailed{}`.
Next: `get_attribute_config_5` (AttributeConfig_5) so Jive's attribute panel can
list and display attributes.
