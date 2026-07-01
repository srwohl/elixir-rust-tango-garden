# Coverage & gaps — what's built, what's missing

A standing map of where the reimplementation stands against real Tango (cppTango
V11 / `tango.idl`). Read after docs/12 (interop strategy) and docs/13 (the codegen
& projection model). Updated 2026-07-01.

The guiding claim (docs/11–12): the **wire** is a pure function of the IDL type
shape, so it can be captured as a language-neutral corpus and re-emitted natively.
Everything Tango does *above* the wire — events, polling, locking, audit — is
behavioural policy layered on top, and is deliberately out of the wire corpus.

## The layer cake

```
  ┌─────────────────────────────────────────────────────────────┐
  │  behavioural subsystems  (events, polling, locking, blackbox,│  ← mostly UNBUILT
  │                           admin device, attr-property mgmt)   │
  ├─────────────────────────────────────────────────────────────┤
  │  canonical / projection  (TangoDevice facade, lift/project)   │  ← BUILT (attributes+command)
  ├─────────────────────────────────────────────────────────────┤
  │  operation dispatch      (per-version traits, dispatch_*)     │  ← BUILT (skeleton)
  ├─────────────────────────────────────────────────────────────┤
  │  GIOP framing            (message header, request/reply)      │  ← BUILT in Elixir IR, NOT in Rust
  ├─────────────────────────────────────────────────────────────┤
  │  CDR codec               (types, Any, alignment, byte order)  │  ← BUILT + hardened
  ├─────────────────────────────────────────────────────────────┤
  │  IR                      (88 type + 7 interface goldens)      │  ← BUILT, complete vs tango.idl
  └─────────────────────────────────────────────────────────────┘
```

## What is complete

- **IR — every type and operation in `tango.idl`.** All 88 named composites
  (struct/union/exception/typedef) are goldens; every enum is modelled inline;
  every operation across `Device`…`Device_7` is captured (a diff of the
  authoritative `tango.idl` against `ir/` shows no missing type or op). Locked by
  a JSON Schema and an Elixir validator that agree.
- **CDR codec (Profile A, unbounded), Elixir + Rust.** Byte-identical to the
  omniORB-validated oracle over 111/111 fixtures. `Any` is the closed `TangoAny`
  enum. Hardened for hostile input: fallible decode, bounds checks, a length-DoS
  guard, repo-id `Any` discrimination, big/little byte order, and a fault reply
  path (docs/13 "Runtime hardening").
- **Server skeleton + canonical facade.** Per-version wire traits + `dispatch_*`,
  and the `TangoDevice` facade over a canonical model: **read / write / write_read /
  command** all bind by op shape and reuse one set of `lift`/`project` edges
  (docs/13). `set_attribute_config*` binds too. Every canonical method returns
  `Result<_, DevFailed>`.

## What is missing

### A. Codec / wire layer

| Gap | What it is | Why deferred / needed for |
|-----|-----------|---------------------------|
| **GIOP framing in Rust** | The 12-byte message header + request/reply headers exist as Elixir IR (`Tango.IR.Giop`) but are not emitted to Rust. The Rust `Dispatch::{Reply,Fault}` carry *bodies*; nobody frames them into a GIOP reply yet. | Needed the moment the Rust side must actually talk to a peer (client or server). First real networking prerequisite. |
| **Bounded / embedded-C profile** | `profile_bound` in the IR is the seam; Profile A ignores it (`Vec`/`String`). The no-malloc C flagship needs bounds + a closed `Any` + fixed buffers. | A device-class decision; do it *after* Rust proves the unbounded IR (fight one unknown at a time). |
| **Foreign-encoder `Any` validation** | Decode now matches on repo id (robust to a foreign `name`/member layout), but is still only *proven* against our own oracle. | Wants a real captured cppTango `command_inout` to validate a foreign TypeCode end-to-end. |
| **Big-endian against a real peer** | Byte order is implemented and round-trips locally, but not validated against a big-endian omniORB. | Low priority (little-endian dominates); validate opportunistically. |
| **Pipes** | `DevPipe*` recursive types + the 3 `read/write/write_read_pipe_5` ops stay on the `Opaque` seam. | Deprecated upstream; intentionally not modelled. |

### B. Behavioural / server subsystems (the bulk of what remains)

None of these are wire types — they are policy cppTango implements on top, so they
are new *runtime* work, not codegen. Named after their cppTango sources:

- **Events (pub/sub).** `EventSupplier` / `NotifdEventSupplier` / ZMQ. We have the
  event *body* types (`AttDataReady`, `EventProperties`, `DevIntrChange`) and
  proven ZMQ-event CDR interop from the BEAM, but no event *machinery*:
  subscription, heartbeat, the event socket lifecycle, change/periodic/archive
  criteria. **The highest-value next subsystem** — it is how real clients consume
  attributes.
- **Polling & cache.** `PollThread` / `PollRing` / `PollObj`, and the `DevSource`
  `DEV`/`CACHE`/`CACHE_DEV` semantics on reads. Attribute values can be served
  from a poll buffer rather than hardware.
- **Locking.** `DServer_lock` — a client takes an exclusive lock on a device;
  writes from others are refused. Consumes caller identity.
- **BlackBox.** A per-device ring of recent client requests (who/when/what),
  fed with `ClntIdent` at the dispatch boundary. See "Identity" below.
- **Admin device (`DServer`).** Every server hosts a management device exposing
  polling/logging/event/lock admin commands. A whole second device surface.
- **Attribute config / property machinery.** `MultiAttribute`, `AttrProperty`,
  alarms (`AttributeAlarm`), the config read/write plumbing beyond the raw
  `get/set_attribute_config` wire ops.
- **Logging & telemetry.** `Logging`, `DServer_telemetry` (OpenTelemetry trace
  context — note `TraceContext` is already a modelled wire type).
- **Forwarded attributes.** `FwdAttribute` + `RootAttRegistry` — a server attribute
  that transparently proxies another device's attribute.
- **Asynchronous calls.** The `*_asynch`/`*_reply`/`CallBack` API (client) and the
  CORBA deferred-reply path (server) — a parallel calling convention over the same
  wire.
- **Groups.** `Group` — one command/read/write fanned out across many devices with
  aggregated replies. Client ergonomics on the same wire.

See **docs/16** for the function-level catalogue of all of these (client
`DeviceProxy`, the admin-device command set, and the 90 Database wire commands).

### C. Identity (`ClntIdent`) — a special case

`ClntIdent` is a single union passed as an *argument* to the `_4`/`_5` ops. In
cppTango its only consumers are the **BlackBox** (audit) and **locking** — in the
data path it is passed through and merely recorded, never shaping a reply. So it is
request **context**, not a data value, and it belongs at the **dispatch/transport
boundary** (where dispatch already decodes it) alongside the op name and the GIOP
client address — *not* threaded through the canonical device methods. Model its
normalization (a tidy `Identity` enum) when its consumer (BlackBox/locking) is
built. Until then the generated `ClntIdent` union is already usable.

### D. Client layer (Elixir)

- **Retire `DeviceProxy`'s informal version handling.** The client still returns
  raw versioned structs (`AttributeValue_5` vs `_4`); the canonical model is meant
  to replace that with one typed concept + projections. Mirror image of the server
  facade.

### E. Cross-cutting engineering

- **Regen-idempotence guard for the generated Rust.** The Elixir IR / semantic
  artifacts have "re-render == committed, byte-identical" tests; the generated
  `.rs` files (canonical/facade/generated/server) do **not**. A "regenerate + `cargo
  fmt` produces no diff" check would close the drift risk (the generated files are
  committed *and* regenerated).
- **`DevFailed` → GIOP reply-status framing.** A `Dispatch::Fault` carries an
  encoded `DevFailed` body; turning it into a proper GIOP user-exception reply is
  part of the GIOP-framing gap (A).

## Suggested order

1. **Events** — the highest-value behavioural subsystem; unlocks real clients, and
   the ZMQ + body-type groundwork already exists.
2. **GIOP framing in Rust** — the prerequisite for any real networking, and where
   the `Fault` reply path lands.
3. **Elixir consumer** — retire `DeviceProxy` versioning onto the canonical model.
4. **Regen-idempotence guard** — cheap; do alongside any of the above.
5. Later: polling/cache, locking + BlackBox + identity normalization, admin device;
   then the **bounded/embedded-C profile** (the flagship) once the unbounded IR is
   fully exercised.
