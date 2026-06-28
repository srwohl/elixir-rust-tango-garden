# Surfaces map — what must be resolved before we design the API

**Purpose.** Tango is not one protocol; it's a stack of *surfaces*. Before we
commit to an Elixir API, we resolve each surface to "proven / partial / open" so
the API is shaped by what BEAM↔Tango actually can and can't do — not by guesses.

This is a living document. Status legend: ✅ proven · 🟡 partial · ⬜ open.

Grounded in `vendor/tango-idl/include/tango.idl` (Tango 10.x): 1 module, 7
versioned `Device` interfaces, 46 structs, **3 unions**, 11 enums, 48 typedefs,
16 `DevVar*Array` carriers, and a ZMQ event subsystem that lives **outside** the
IDL.

---

## The two architectural roads (decide LAST)

Both are kept open; surfaces inform which we pick (or whether we run both).

- **Road A — orber-based.** Reuse Erlang `ic` + `orber` as the CORBA stack. Q1/Q2
  proved this compiles and interoperates. Risk: orber is unmaintained, GIOP 1.1,
  CORBA semantics leak into the API.
- **Road B — CORBA-free.** Use `ic` only as an IDL *parser/AST*, hand-write GIOP
  marshalling (or a minimal IIOP) + ZMQ, own the wire. More work, cleaner API,
  no orber dependency. The `erl_plain` output (Q1) is the seed.

---

## Surfaces

### S1 · Type system & CDR marshalling (the data plane)  🟡 (codec built in Elixir)
Every call carries Tango types: 16 `DevVar*Array`, structs, the 3 unions
(`AttrValUnion`, `ClntIdent`, `TraceContext`), and `any`.
- **Proven:** IDL compiles (Q1); `string`+`DevState` round-tripped (Q2). Now a
  real **Elixir CDR codec** (`tango_ex/`, `Tango.CDR`) marshals a struct
  (`ZmqCallInfo`) and a `sequence<double>` (`DevVarDoubleArray`), validated
  byte-for-byte against **omniORB** golden bytes (differ only in alignment
  padding). Both the **plain** (pure-Elixir) and **orber** (via shim) roads work
  from Elixir and cross-decode to identical values. Minimal CORBA `Any`/TypeCode
  support now works for real Database command traffic: `Any<DevString>` input
  and `Any<DevVarLongStringArray>` output. See `docs/05-findings-s1.md`.
- **Open:** the remaining carriers, and the hard cases — `AttrValUnion` (15-way
  union) and the rest of `any`. These gate S3 (attributes).
- **Discovery Q:** "Do all Tango data carriers marshal identically between our
  codec and omniORB?" — *yes so far, for struct + double sequence.*

### S2 · Synchronous device calls (`command_inout`)  🟡
The heart of Tango: `any command_inout(in string command, in any argin)`.
- Needs S1's `any` to work. Versions: `command_inout` _2/_4 add source + identity.
- **Proven:** plain Elixir invokes `command_inout("DbImportDevice", DevString)`
  on the live cppTango Database and decodes the returned
  `DevVarLongStringArray`. It also invokes `DevString` and `DevVoid` on the live
  `sys/tg_test/1` device after Database name resolution.
- **Discovery Q:** "Can a client run an arbitrary command with typed in/out `any`
  args against an Erlang device?" — *partial; one real Database command works.*

### S3 · Attributes subsystem  ⬜
`read_attributes` _/2/3/4/5, `write_attributes` _/3/4, `write_read_attributes`,
`get/set_attribute_config` _/2/3/4/5. Carries `AttrValUnion` (15-way variant on
`AttributeDataType`), `AttrQuality`, `AttrDataFormat`, dims, timestamps.
- Largest surface by operation count (~20 ops). The versioned `AttributeValue`
  / `AttributeConfig` structs (\_3/\_4/\_5) are where most schema churn lives.
- **Discovery Q:** "Can we serve a read/write attribute with the full
  AttrValUnion value + quality + config?"

### S4 · Commands metadata & history  ⬜
`command_list_query`, `command_query`, `*_history_*`. Carries `DevCmdInfo*`,
`DevCmdHistory*`. Lower risk (mostly structs + sequences).

### S5 · Pipes (Device_5+)  ⬜
`get/set_pipe_config_5`, `read/write/write_read_pipe_5`. Carries `DevPipeData`,
`DevPipeBlob`, `DevPipeDataElt`, `DevVarPipeDataEltArray` — **recursive blob**
type. Highest type-complexity surface.

### S6 · Error model  🟡
`DevFailed` / `DevError` / `MultiDevFailed`, `ErrSeverity`. Every op `raises`.
- **Proven indirectly:** stubs compile. **Open:** does an Erlang-raised
  `DevFailed` surface as a proper CORBA user exception in an omniORB client?
- **Discovery Q:** "Does a server-side DevFailed propagate as a typed exception?"

### S7 · Identity & locking  ⬜
`ClntIdent` union (`CppClntIdent`/`JavaClntIdent` + _6 variants),
`LockerLanguage`. Device locking semantics. Needed for write paths (_4/_5 ops
take `cl_ident`).

### S8 · Events — ZMQ (OUTSIDE the IDL)  🟡 (transport + CDR proven)
Tango events do **not** use CORBA. Subscription is a *command*
(`zmqEventSubscriptionChange`) returning ZMQ endpoints; events then flow over
ZMQ PUB/SUB. The IDL only defines the marshalled payload (`ZmqCallInfo`,
`EventProperties`, `AttDataReady`, `DevIntrChange`).
- **Proven (`docs/04-findings-s8.md`):** wire format reverse-engineered (event =
  4 frames `[topic,endian,CDR ZmqCallInfo,CDR data]`, heartbeat = 3 frames).
  Erlang **chumak** PUB → C++ **libzmq** SUB works; a hand-rolled CDR
  `ZmqCallInfo` was decoded by **real omniORB** with all fields correct. So both
  the ZMTP transport and CDR byte-compatibility hold from the BEAM.
- **Open:** real event **data body** (`ZmqAttributeValue_4/_5`, depends on S1);
  the subscription handshake via the admin device (S10); reverse direction
  (BEAM SUB ← cppTango PUB); heartbeat cadence/topic-name exactness.

### S9 · Naming & connectivity (the Database)  🟡
**Update:** `Tango.IOR.parse/1` decodes a stringified IOR → host/port/object_key/
type_id (validated vs the real Q2 Tango IOR). `Tango.DeviceProxy` builds from
IORs/corbalocs and now uses Database `DbImportDevice` to resolve device names to
exported IORs. With the local `sys/tg_test/1` running, the full name-to-proxy
path is proven against the live Database.

Clients don't use raw IORs (Q2's shortcut). They use `TANGO_HOST` → the **Tango
Database**, itself a Tango device (`sys/database/2`) with a large command set,
that maps `domain/family/member` → device-server IOR. Plus a CORBA Naming Service.
- **Big surface.** Either implement the DB device's command set, or impersonate
  enough of it, or register into an existing TANGO DB.
- **Discovery Q:** "How does a cppTango client resolve and reach an Erlang device
  — via a real TANGO DB, or a minimal NS/DB shim?"

### S10 · Admin device (dserver)  ⬜
Every device server exposes a `dserver/<server>` admin device with commands
(DevRestart, QueryDevice, polling control, event subscription, etc.). Required
for a server to behave like a real Tango server.

### S11 · Interface versioning / negotiation  🟡
`Device` … `Device_7`; clients pick the highest version both support.
- **Proven:** all 7 generate & compile (Q1), Device served (Q2). **Open:** the
  version-negotiation handshake a real client does.

### S12 · Transport / GIOP  🟡
- **Proven:** IIOP/GIOP **1.1** works orber↔omniORB (Q2). Plain Elixir now
  builds GIOP requests, parses replies, and invokes `ping`/`name`/`state` plus
  `command_inout("DbImportDevice", ...)` against the live cppTango Database on
  `localhost:10000`; it also invokes `DevString`/`DevVoid` on the exported
  TangoTest device. **Open:** GIOP 1.2 request shape, bi-directional, richer
  exceptions, timeouts, reconnection.

---

## Proposed resolution order (slow + dependency-driven)

1. **S1 data plane** — richer-payload marshalling (arrays, struct, union, `any`).
   Gates S2/S3/S4/S5. *Do this next.*
2. **S2 command_inout** — first real Tango call.
3. **S6 error model** — DevFailed propagation (small, high-value).
4. **S3 attributes** — the big one; the API's center of gravity.
5. **S8 events (ZMQ)** — independent transport; can be explored in parallel.
6. **S9 naming/DB + S10 admin** — connectivity to a *real* cppTango client.
7. **S4 / S5 / S7 / S11 / S12** — fill in metadata, pipes, locking, versioning, GIOP.

Only after the surfaces are mostly green do we **design the Elixir API** — the
shape (GenServer-per-device? attribute structs? event PubSub?) should fall out of
what each surface proved tractable.

## How each surface gets resolved
Each becomes a numbered research question (`docs/0N-findings-qN.md`) with a
runnable experiment in `scripts/` + `interop/`, exactly like Q1/Q2. We don't
write API code until a surface it depends on is ✅.
