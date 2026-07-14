# Server runtime plan — DeviceImpl, admin device, polling, events, locking

Companion to docs/16 §B (what a device server must eventually implement) and
docs/15 §B (the coarse gap list). docs/17 already placed the *contract* — the
generated per-version `Device`…`Device_7` servant traits + `dispatch_*` +
canonical `TangoDevice` facade, all built, all wire-complete — in its own crate
(`tango-server-api`) and deliberately left the runtime unbuilt. This doc is
that runtime's docs/18: it fixes *how the server is shaped* so `tango-server`
doesn't grow cppTango's own god objects. Grounded in a full read of the real
cppTango C++ server source (`src/server/*.cpp`, a vendored copy at
`~/repo/greenfield/raw/tango/cppTango/src/server/`), not just our own prior
coarse inventory. Compiled 2026-07-05.

## Revisions (second pass, same day)

The first pass of this doc made several judgment calls silently instead of
presenting them as forks — caught by a supervisor self-critique pass, not by
new research. Resolved and folded in below: `BY_CLASS`-equivalent locking is
scoped into v1, not deferred (§ concurrency model, decisions 3); polling
batches attributes sharing a device+period from v1, not "one task per
attribute" (decision 5); the blocking driver is explicitly tokio-free-core
only, since forwarded attributes require the tokio feature via `tango-client`
(decision 2); dynamic attribute/command creation at runtime is in scope from
the start (decision 11, cross-checked against PyTango's own `add_attribute`/
`add_command` API); the IDL version floor is `Device_6` (decision 12, matching
PyTango's `LatestDeviceImpl`); a stock-client interop checkpoint is now in the
task ladder (S3, S7); and telemetry admin commands + `SubDevDiag` moved from
"deferred" to in-scope in the gap table, per explicit sign-off.

## Revisions (third pass, same day)

Two things this doc left underspecified, caught by explicit follow-up
review rather than new research: `always_executed_hook` was named twice
(decision 8's trait surface, the `dispatch.rs` sketch) but never given its
own semantics — call cardinality, ordering relative to locking/is_allowed,
error behavior, and its coupling to the polling pipeline (decision 5) were
all left implicit. Fixed below in a dedicated subsection under Axis 2, not
folded quietly into the existing prose. Second: the author-facing API had
only one layer designed (decision 8's trait + decision 4's hand-built
class-level spec) — structurally sound but exactly PyTango's *old*,
low-level API shape (explicit registration, no decorator sugar), with no
answer to the ergonomic HLAPI layer PyTango added later and that most
authors actually use today. This was a real fork — whether to add that
layer at all, and if so whether it replaces, parallels, or absorbs
decision 10's manifest-driven CLI — surfaced to the user rather than
resolved silently ([[feedback-surface-forks-in-early-design]]), and
resolved as: add the layer, and retarget the CLI onto it. Decision 13 below
records the resolution; decision 10's text and the authoring-CLI section
are updated to match, and the task ladder gains a new task rather than
silently changing what an existing task number means.

## Revisions (fourth pass, same day)

Caught via docs/21's TangoTest rewrite exercise, not new research: the
author-facing surface never got an event-*push* API at all. Every event
this doc designed (§ decision 5, `polling.rs`) is library-computed from a
poll tick — but real cppTango also supports an attribute pushing its own
change/archive/user event on demand, on any thread, decoupled from polling
entirely (`DeviceImpl::push_change_event`/`push_archive_event`/`push_event`/
`push_data_ready_event`/`push_pipe_event`, `set_change_event(implemented,
detect)` to declare it, "Not Polled" to opt an attribute out of the poll
pipeline). TangoTest itself proves this isn't a hypothetical: its
`long_scalar_ts_past`/`long_scalar_ts_future` attributes are registered
`set_change_event(true, false)` and marked Not Polled, and `gen_data()`
calls `push_change_event(name, value, a_deliberately-skewed timestamp,
ATTR_VALID)` directly — proving a client-visible timestamp the author sets
by hand, impossible to reach via the automatic poll-tick path this doc
designed. Second, and worse: Axis 1's crate table below claims
`tango-server` depends on "`tango-zmq-events` (supplier side)" and that
`events.rs` "wraps tango-zmq-events' supplier side" — checked against the
actual crate and **that supplier side does not exist**: `wire.rs` only has
decode-direction functions (`parse_frames`/`decode_payload`), and
`consumer.rs` is SUB-side only. Fixed below: decision 14 designs the
author-facing push API and the `AttrSpec` fields needed to opt an attribute
out of automatic polling; decision 2 is amended (event publishing, not just
forwarded attributes, turns out to need the `tokio` feature, since the
`zeromq` crate's dependency is gated behind it); Axis 1's crate table and
`events.rs` description are corrected to state the supplier module as new
work, not an existing wrap.

## Revisions (fifth pass, same day)

Caught the same way as the fourth pass — via the docs/21 TangoTest exercise,
this time checking `attribute_factory()` exhaustively rather than a couple
of representative attributes: **every one of TangoTest's 70 attributes is
marked "Not Polled" in the real source**, not just the two manual-push
timestamp attributes decision 14 covered. Polling, in any real deployment of
this device, is turned on entirely through the Database — cppTango's
`polled_attr` device property, already a first-class concept in this
project's own `tango-client::db::Database` client (`get_device_property`/
`put_device_property`'s own tests use `"polled_attr"` as their example) —
not by anything in the device's compiled source. The same is true, more
generally, for event criteria (`abs_change`/`rel_change`/`event_period`/
`archive_period`) and alarm thresholds: `UserDefaultAttrProp` (what
`attribute_factory()` sets, i.e. decision 4's `AttrSpec`) is only the
*fallback* cppTango's `Tango::Attribute::get_properties()` uses when the
Database has nothing configured — a class-level or device-level DB property
silently wins whenever set, read automatically at startup, no author code
involved. Decision 4's `AttrSpec` and decision 14's `polled`/`change_event`/
`archive_event` fields were designed as if author-supplied values were
final; they're compiled-in defaults only. Fixed below: decision 15.

## Revisions (sixth pass, same day)

User raised three more consumption-side needs at once: batched/multi-point
event delivery for graphing, "forms need the last value," and historical
("go back in time") reads. Checked each against real cppTango source
(vendored clone, `src/server/DServer_event.cpp`) and against this
project's own already-built `tango-webview`/`tango-pump`/docs/22, rather
than assumed:

- **No synthetic "current value" event on subscribe exists in real
  cppTango** — verified directly, `DServer::event_subscription`
  (`DServer_event.cpp:358-489`) is pure validation and bookkeeping (checks,
  `store_subscribed_client_info`, event-counter init, socket setup);
  nothing in it reads or pushes a value. This overturns an assumption an
  earlier pass would have made by analogy to other pub/sub systems — real
  Tango clients get "the current value" via an ordinary synchronous read
  *before* subscribing, never via the event channel. Confirms, rather than
  changes, docs/22's already-designed `AttributeInfo.current` (zero-traffic
  cache read) + `Subscription.attributeEvents` (diffs only) split — no new
  mechanism needed for "forms need last value."
- **Subscription is validated against decision 14/15's own state, and this
  *was* a real gap** — same function, verified: subscribing to change/
  archive/alarm events throws `API_AttributePollingNotStarted` unless the
  attribute is already polled (decision 15's `polled_attr`) or configured
  for manual push (decision 14's `EventPushMode::Manual`/`Both`) —
  subscribing never implicitly starts polling. Change/archive subscription
  on non-exempt types (anything but `state`/`string`/`boolean`/`encoded`/
  `enum`) additionally throws `API_EventPropertiesNotSet` if neither
  `abs_change` nor `rel_change` (decision 15's DB-sourced criteria) has
  ever been set. Neither check existed anywhere in this doc — fixed as
  decision 16.
- **Batched multi-point delivery for graphing already exists, one layer up,
  and is a distinct concern from anything in this doc** — `tango-webview`'s
  `EventHub` (`tango-webview/src/events.rs`) already batches multiple
  events into one WebSocket frame (`event_batch_frame`, an array of points)
  for exactly the "don't draw one point at a time" reason named. What
  *was* missing, and is genuinely this doc's concern: an author-facing way
  to push several already-known, individually-timestamped samples in one
  call (e.g. TangoTest's own `gen_data()` regenerating many attributes per
  tick) rather than one `push_change_event` call site per sample. Added as
  an amendment to decision 14 below — an ergonomics convenience over N
  discrete wire events, explicitly **not** a new Tango event kind (stock
  Tango has no wire carrier for "one event, many timestamps"; a subscribed
  client still receives N separate events).
- **"Go back in time" is already scoped as a non-goal for `tango-server`
  itself** — docs/19's `tango-pump` "Real DB output" leg and docs/22's
  `AttributeInfo.history` are exactly the answer, already designed
  (if not yet built) elsewhere; this doc gains an explicit gap-table row
  saying so, so a reader of docs/20 alone doesn't wonder whether the device
  or admin should keep its own history buffer.

## What already exists — no new wire work

- **`tango-giop`**: `parse_request` (decodes a GIOP Request into object_key +
  operation + a message-origin-aligned body reader) and `frame_dispatch`
  (turns a `Dispatch::{Reply,Fault,Malformed,UnknownOp}` outcome into GIOP
  Reply bytes) already exist — the server-side framing half of docs/17's
  "Locate + connection-control messages" gap table row is the only thing
  still open at the framing layer.
- **`tango-server-api`**: generated `Device`…`Device_7` traits (one method
  per IDL op, `unimplemented!()` default bodies, inherits-chain delegation)
  + `dispatch_Device_N` (decode args → call method → encode reply/fault) +
  the canonical `TangoDevice` facade (`command_inout`/`read_attribute`/
  `write_attribute`/`write_read_attribute`/`*_config`, each implemented once
  and projected to every wire version). Proven structurally
  (`tests/server_dispatch.rs`, `tests/facade.rs`).
- **Missing**: everything above dispatch — the process that owns listening
  sockets, device *instances* (not just the trait), class-level command/
  attribute/pipe registration, polling, event publication, locking, the
  admin device, BlackBox. That is `tango-server`, a new crate, and it is
  the entire subject of this doc.

## The god objects we're designing against (confirmed from cppTango source)

cppTango's server side has the same two diseases as its client side
(docs/18's framing), now confirmed concretely by reading the source rather
than assumed by analogy:

- **`DeviceImpl` is shallow, like `DeviceProxy` was.** The real command
  dispatch chain is `command_inout_4` → `command_inout_2` →
  `DeviceImpl::command_inout` → `DeviceClass::command_handler` →
  `Command::execute`. Only the last two steps are genuinely per-class/
  per-command logic; everything above is versioned wire plumbing our
  generated `dispatch_Device_N` already *is*. So `tango-server-api` is not
  just "the contract" — it is the literal Rust shape of cppTango's own
  dispatch fan-in, one layer removed from `DeviceClass::command_handler`.
  Attribute read dispatch is similarly a single shared workhorse
  (`read_attributes_no_except`) reused by all three legacy `read_attributes_3/
  4/5` callers via a version-tagged union (`AttributeIdlData{data_3,data_4,
  data_5}`, only one pointer populated) — a C++-ism we replace with a plain
  Rust enum, not port.
- **`Util` is the real `ApiUtil`-of-the-server.** Confirmed to directly own:
  the ORB/POA, the `Database*` handle, a **borrowed, non-owning pointer**
  into `DServer`'s own class list (`cl_list_ptr`, a genuine C++ lifetime
  hazard we simply don't reproduce — Rust ownership through the registry
  instead), the poll-thread pool + device→thread routing table, both event
  suppliers (raw-pointer-owned), and `SubDevDiag`/`RootAttRegistry`
  singletons. Cure: the same medicine as docs/18 decision 3 — a small owned
  registry holding handles, not engines. Concretely scoped in Axis 2/3 below.
- **The genuinely new problem the client didn't have**: cppTango's per-device
  concurrency model. This is the one finding load-bearing enough to fix a
  decision around before anything else.

## The concurrency model (read this before writing any runtime code)

`AutoTangoMonitor`/`TangoMonitor` (`server/AutoTangoMonitor.cpp`,
`include/tango/server/TangoMonitor.h`) is not a plain mutex:

- **Recursive by the same thread** (a command handler calling back into
  another guarded path on the same device doesn't self-deadlock — the
  monitor tracks `locking_thread` + a re-entrancy counter).
- **Cross-thread contention resolves by timeout-and-throw**, not blocking
  forever: `API_CommandTimedOut` if another thread holds it past
  `DEFAULT_TIMEOUT`. This is the actual origin of that classic Tango error.
- **Chosen granularity is a per-process knob, `SerialModel`**:
  `BY_DEVICE` (default) / `BY_CLASS` / `BY_PROCESS` / `NO_SYNC`, selecting
  which monitor (`DeviceImpl::only_one`, `DeviceClass::only_one`, or
  `Util::only_one`) `AutoTangoMonitor`'s constructor takes.
- **A second, always-on axis exists independent of `SerialModel`**:
  `DeviceImpl::poll_mon` (`get_poll_monitor()`) guards the polling
  cache/ring specifically — reads with `DevSource::CACHE` take *this* lock,
  not the SerialModel-selected one. A device server therefore has two lock
  axes per device, not one: "am I allowed to execute a command/attribute
  call right now" and "is the poll cache being mutated right now."
- **Writes are serialized even under `NO_SYNC`.** Every mutating dispatch
  entry (`write_attributes_4`, `set_attribute_config_*`, `write_pipe_5`,
  `write_read_pipe_5`, `set_pipe_config_5`) constructs
  `AutoTangoMonitor(dev, force=true)`, which takes the per-device monitor
  regardless of the configured model. `NO_SYNC` only means *reads and plain
  `command_inout`* skip locking — the library still protects its own
  mutating entry points.
- **`Init` gets bespoke, inverted-condition locking**
  (`NoSyncModelTangoMonitor`): it only takes the lock when the global model
  *is* `NO_SYNC` (every other model already locked at the outer dispatch, so
  `Init`'s body doesn't need to lock again) — because destroying and
  rebuilding device state is uniquely dangerous, cppTango treats it as
  "always exclusive," full stop, independent of the configured model.

**Rust translation (the decision this section exists to justify):** an
**actor per serialization group** — a task owning a mailbox of `(device_id,
op, body, reply: oneshot)` — processed one at a time, gives whichever
`SerialModel` granularity the group was built at *for free*, with no
explicit lock at all: mailbox processing order *is* the serialization. The
group is a **configuration choice at class-spec build time, not a later
add-on**: `BY_DEVICE` spawns one actor per device instance, each owning
exactly one device's state (the common case — independent devices, own
hardware/socket each); `BY_CLASS` spawns **one actor per class**, owning a
`HashMap<DeviceId, DeviceState>` for every instance of that class in one
mailbox — the natural Rust shape for "all axes on one serial bus share one
lock," since one task processing one mailbox one message at a time already
*is* mutual exclusion across every device it owns; `BY_PROCESS` is the same
shape with one process-wide actor owning every device. Same actor code, one
parameter (how many devices' state it owns), not three different
concurrency mechanisms — this is what let `BY_CLASS` move from "later
routing layer" to "in scope now" once the framing was right. `NO_SYNC` stays
a genuine follow-up (skip the mailbox for reads only; writes still funnel
through *some* group's mailbox regardless, matching cppTango's own
`force=true` behavior).

The second axis (poll cache) is **always per-device regardless of
`SerialModel` grouping** (confirmed: `poll_mon` lives on `DeviceImpl` itself
in cppTango, independent of which monitor `AutoTangoMonitor` picks) — a
`watch` channel or `ArcSwap` snapshot per device, written by that device's
poll task and read directly by `DevSource::CACHE` reads, never touching any
group's mailbox. This stays a separate primitive under every `SerialModel`
choice, mirroring `poll_mon`'s independence exactly.

## Decisions (fixed)

1. **Multicast (ZMQ PGM/EPGM) — recognized, not reproduced.** cppTango's
   `ZmqEventSupplier` opens a per-attribute `epgm://` PUB socket when a
   DServer property (`mcast_event`, not an attribute property, not any
   command) names that attribute — plus a "double send" fallback to unicast
   for same-host subscribers, since ZMQ can't PGM to a local peer. PGM/EPGM
   needs libzmq; the pure-Rust `zeromq` crate this workspace already depends
   on (docs/18 decision 2, no-FFI) has no multicast transport. **We will not
   build this** unless the no-FFI decision is revisited — call it a
   permanent, explicit gap, not a silent omission. Every attribute is served
   over the unicast ZMQ pub/sub path already proven client-side.
2. **Sans-io core, two drivers — blocking and tokio — but the blocking
   driver is a tokio-free-core-only deployment.** Same recipe as
   `tango-iiop` (docs/17 §2–3): a servant-side sans-io core (`Acceptor` —
   accept connections, route by object_key, feed `parse_request`/
   `frame_dispatch`, no I/O types) with a `blocking.rs` driver
   (`std::net`, thread-per-connection — this is not a compromise, it's
   what omniORB/cppTango servers do by default) and a `tokio.rs` driver
   behind the `tokio` feature. **Caveat surfaced on review and kept, not
   hidden**: forwarded attributes (decision 9) hold an internal
   `tango-client::DeviceProxy`, and `tango-client` is tokio-only (docs/18
   decision 1) — so a server using forwarded attributes requires the
   `tokio` feature regardless of which driver serves its own incoming
   connections. A plain device with no forwarded attributes can run fully
   blocking, no tokio in the dependency tree at all; a device with any
   forwarded attribute needs `tokio` on. Document this as a real constraint
   in the crate's own docs, not a silent gap. **Amended, fourth pass**: this
   caveat is broader than forwarded attributes alone — `tango-zmq-events`'
   `zeromq` dependency (needed for the event-supplier/PUB side, decision 14)
   is itself gated behind that crate's own `tokio` feature (`Cargo.toml`:
   `zeromq = { ..., optional = true }` under `features.tokio`), so **any
   device that publishes events at all — polled or manually pushed — also
   needs the `tokio` feature**, not just devices with forwarded attributes.
   The fully-blocking, tokio-free case is therefore narrower than first
   scoped: a device with no forwarded attributes *and* no attributes
   configured for change/archive/user events (decision 5 or 14) — plausible
   for a pure command-only device, but not the common case.
3. **Device concurrency = actor-per-serialization-group**, per the section
   above — `BY_DEVICE` (one actor per device instance) is the default
   grouping, but `BY_CLASS` (one actor owning every instance of a class,
   for devices sharing one physical resource — multiple axes on one serial
   bus, one shared controller) is **scoped into v1**, not deferred: the
   first devices this runtime targets include ones that share hardware
   across instances of a class, so per-device isolation would be actively
   wrong as the only option from day one. `BY_PROCESS`/`NO_SYNC` remain
   later follow-ups (same shape, no forcing use case yet). The grouping is
   chosen when a class's spec is built (part of `device_class.rs`'s output,
   not a per-call decision).
4. **Command/attribute/pipe registration is two-tier**, mirroring
   `DeviceClass`: a **class-level spec** built once at server startup
   (the `command_factory`/`attribute_factory`/`pipe_factory` equivalent —
   shared read-only table across every instance of that device class) plus
   a **per-instance dynamic override** (cppTango's
   `device->get_local_command_list()` fallback — runtime-added commands/
   attributes on one specific device). Command lookup checks the dynamic
   table first... no — cppTango checks class-level first, then per-device;
   we keep that order, since a class-level command should not be silently
   shadowable by a dynamic one added later on one instance.
5. **Polling and eventing are one pipeline, not two** (confirmed: the poll
   thread's `poll_attr()` reads the attribute *and* runs change/archive/
   periodic detection *and* pushes events, all in the same tick, using the
   very same `read_attributes_N` path a CORBA client would trigger — there
   is no separate internal read hook for polling). Rust: one task **per
   device+period group** (every attribute on one device sharing one poll
   period is one task, batched into a single `read_attributes`-shaped
   request into that device's mailbox) that (a) sends the batched read —
   reusing the exact dispatch path a real client uses, so live and polled
   reads can never diverge — (b) stores each result into its own small ring
   (`PollRing` equivalent) and the per-device cache snapshot, and (c)
   evaluates abs/rel-change or period criteria per attribute and pushes an
   event if met. **Corrected on review**: the original draft of this
   decision proposed one task per *attribute*, but cppTango's
   `read_attr_hardware(indices)` hook exists specifically so a device
   author can do one hardware transaction covering many attributes at
   once (e.g. one serial read returning several channels) — independent
   per-attribute polling tasks would each issue their own single-attribute
   read and silently defeat that batching for any device relying on it.
   Grouping by device+period (mirroring cppTango's own `WorkItem`
   batching) keeps the hardware-access contract intact. Deliberately
   **not** ported: cppTango's load-balanced poll-thread *pool* with
   device→thread affinity configuration (`polling_threads_pool_conf`) —
   that exists because C++ threads are expensive; Tokio tasks aren't, so
   one task per device+period group (not per poll-thread-pool-slot) is the
   ergonomic default ([[feedback-ergonomics-over-cpptango-parity]]).
6. **BlackBox is structured internally**, projected to cppTango's
   pre-rendered human-readable strings only at the wire boundary (the
   `BlackBox` admin command's actual reply shape is `DevVarStringArray` of
   formatted lines — that's cppTango's wire contract, not an internal data
   model worth copying). `ClntIdent` (identity: PID + language, no username
   field exists anywhere in Tango) is captured at the dispatch boundary
   alongside the op name, per docs/15 §C — never threaded through device
   methods.
7. **Locking semantics are reproduced exactly** (client-visible, so
   ergonomics-over-parity does not apply here): gates writes/`set_*config`/
   pipe-writes and IDL-2/4 `command_inout` dispatch only — never reads, never
   base `command_inout` — with a per-command `AllowedCmd` DB-configured
   bypass list, lazy time-based lease expiry (no server-side dead-client
   detection at all — renewal is entirely client-driven, matching
   `tango-client`'s own `confirm_event_subscription` keep-alive pattern
   already built for events), and `ReLockDevices` batch semantics
   (best-effort per device, errors collected not fail-fast).
8. **The author trait mirrors `DeviceImpl`'s actual (small) virtual
   surface** — `init_device`/`delete_device`/`always_executed_hook`/
   `server_init_hook`/`read_attr_hardware`/`write_attr_hardware`/
   `dev_state`/`dev_status`/`signal_handler` — not the ~100-method dispatch
   surface, which stays exactly what `tango-server-api` already generates
   plus `tango-server`'s factory/dispatch plumbing in front of it.
9. **Forwarded attributes route through a real internal `tango-client`
   `DeviceProxy` to the root device** — confirmed this is exactly what
   cppTango itself does (`FwdAttribute::read/write` call
   `root_att_dev->read_attribute(...)` like any other client), not a
   same-process shortcut. This is a genuine, deliberate cross-dependency:
   `tango-server` depends on `tango-client`. Config sync (`ATTR_CONF_EVENT`
   subscription) and change/archive/user-event forwarding both ride
   `tango-client`'s already-built event subscription surface.
10. **The authoring CLI is spec-driven codegen**, matching this project's
    existing IR/codegen split (docs/13) rather than a live administrative
    tool: a manifest (`device.toml`) is the source of truth for a device
    class's attribute/command/pipe/property declarations; the CLI edits the
    manifest and regenerates a source file from it. **Retargeted by decision
    13**: that generated file is no longer a hand-rolled call into the
    low-level `DeviceClassSpec` builder — it is a struct annotated with the
    high-level macros (decision 13), so there is exactly one generated-code
    *shape* in the tree (macro-annotated source, not two competing
    lowerings of the same declarations). The author's hand-written logic
    (attribute read/write bodies, command bodies, lifecycle hooks) still
    lives in a sibling file the generator never touches — the same
    "generated vs. hand-written co-located per layer" convention docs/17
    decision 4 already established, now one level up at the application
    layer instead of the codec layer. Scoped to authoring/scaffolding only;
    a live dynamic-attribute admin tool (talking to a *running* server's
    admin device) is a distinct, later concern.
11. **Dynamic attribute/command creation at runtime is in scope from v1**,
    on the author trait itself (`DeviceActor` gains `add_attribute`/
    `remove_attribute` and `add_command`) — not something the manifest-driven
    CLI can express, since it's a decision the device's own code makes at
    `init_device` time (e.g. a hardware-scanning device discovering its
    channels). This was missing from the first draft entirely; cross-checked
    against PyTango's own server API (`tango.server` — the closest existing
    reference implementation of "high-level device authoring in a language
    with a real ecosystem around it"), which exposes exactly this shape:
    `add_attribute(attr, r_meth, w_meth, is_allo_meth)` and
    `add_command(cmd, device_level: bool = True)`. PyTango's `device_level`
    flag on `add_command` is the same two-tier class-vs-instance split
    decision 4 already fixed, independently confirming that design rather
    than introducing a new one. `async_add_attribute`/`async_remove_attribute`
    exist in PyTango specifically to avoid deadlocking a coroutine calling
    the sync version — not a concern here, since `add_attribute` just mutates
    the calling device's own actor-local dynamic table, no cross-task call.
12. **IDL version floor: `Device_6`.** `tango-server-api` already generates
    `Device`…`Device_7`, but nothing had picked which version the author
    trait's baseline targets. Checked against PyTango, the most relevant
    existing reference implementation: `tango.LatestDeviceImpl` is an alias
    for `Device_6Impl` — the modern, actively-recommended baseline in the
    most widely used high-level Tango server API today. `tango-server`
    targets the same floor: the author-facing surface and admin device
    advertise `Device_6`. Older clients still get `Device_4`/`_5` for free
    (dispatch already delegates up the inherits chain per `tango-server-api`
    decision), and `Device_7`'s one addition
    (`command_list_query_7`/`command_query_7`) rides along at no extra cost
    since it's a trivial override on top of the same table.
13. **The author API is two layers, not one: a low-level trait/builder API
    (unchanged) and a new high-level proc-macro layer that expands into it.**
    cppTango's own tutorial and PyTango both draw exactly this line —
    PyTango's ["old" server API](https://tango-controls.readthedocs.io/projects/pytango/en/latest/how-to/server_old_api.html)
    is dict-based `cmd_list`/`attr_list` registration plus naming-convention
    methods (`read_<attr>`, `is_<cmd>_allowed`) wired up by
    `DeviceClass`'s factory methods; its
    [HLAPI](https://tango-controls.readthedocs.io/projects/pytango/en/latest/api/server_api/server.html)
    layers `@attribute`/`@command` decorators plus `device_property`/
    `class_property` on top, expanding to the exact same `DeviceClass`
    factory tables underneath — HLAPI is documented as *not a new runtime*,
    just sugar over the old one. This doc's decision 8 (`Device` trait) and
    decision 4 (hand-built two-tier factory, `DeviceClassSpec`) already
    *are* the low-level layer — and, being Rust, already skip the one part
    of PyTango's old API that's genuinely awkward (string-convention method
    lookup: `read_<name>` is a compile-time explicit function pointer in a
    builder call here, not a name the runtime has to `getattr` for at
    startup) — so no changes to those decisions. What was missing is the
    HLAPI equivalent:
    - A new `tango-server-macros` proc-macro crate (Axis 1) providing
      `#[tango_server::device]` (on the impl block), `#[attribute]` (on a
      method or field — `dtype`/`access`/`label`/`unit`/`min_value`/
      `max_value`/alarm thresholds as optional macro args, matching PyTango
      HLAPI's `attribute()` kwargs) and `#[command]` (on a method,
      `dtype_in`/`dtype_out` inferred from the method signature when
      unambiguous, override-able otherwise) plus `device_property!`/
      `class_property!` helpers. These expand at compile time into exactly
      the same `DeviceClassSpec` builder calls and `Device` trait impl
      decision 8/4 already define — no parallel dispatch machinery, no
      second runtime representation, purely a source-level convenience,
      exactly mirroring HLAPI's own relationship to PyTango's old API.
    - Decision 10's manifest-driven CLI is **retargeted**, not replaced: the
      file `tango-server-cli` generates is now a macro-annotated struct
      (the high-level shape), not a hand-rolled call into the low-level
      builder. This removes a redundant lowering — previously the CLI would
      have needed its own logic to turn `device.toml` into
      `DeviceClassSpec` builder calls, duplicating exactly what the macro
      layer does; now the CLI only has to emit macro annotations, and the
      macro crate is the single place that knows how to lower to the
      low-level API. The regen-idempotence guard (docs/17, cited in decision
      10) is unaffected — it just diffs a different generated file shape.
    - Dynamic attribute/command creation (decision 11, `add_attribute`/
      `add_command` inside `init_device`) stays low-level-only in both
      APIs, matching PyTango exactly: HLAPI's `@attribute`/`@command` only
      cover statically-known members; runtime-discovered ones are always
      imperative calls against the trait, decorators or not.
    - Escape hatch: an author needing something the macros can't express
      (non-trivial `is_allowed` closures capturing external state, `BY_CLASS`
      shared state across instances, anything decision 11 already covers)
      drops to the low-level API directly and skips both the CLI and the
      macros — the same path PyTango's own docs point old-API authors
      toward when HLAPI falls short of a use case.
    - This was a real fork (add the layer or not; if added, absorb decision
      10's CLI or run parallel to it) rather than an obvious extension, and
      was surfaced to the user before being resolved this way
      ([[feedback-surface-forks-in-early-design]]).
14. **Event push is author-facing and mailbox-bypassing: a cheap `Clone`
    handle (`EventPusher`), not a `&mut self` method — and needs a new
    `tango-zmq-events` supplier module this doc previously assumed already
    existed.** Real cppTango's `push_change_event`/`push_archive_event`/
    `push_event` (unconditional "user event", its own subscription kind)/
    `push_data_ready_event` (signals "re-read me," carries no value)/
    `push_pipe_event` deliberately do **not** take the device's monitor —
    pushing is a one-way fire to the event supplier, not a dispatch entry,
    so it can be called from any thread (cppTango's own multi-threaded
    `gen_data()`-style background workers do exactly this). The actor-per-
    device model (decision 3) makes the Rust translation exactly that
    constraint made concrete rather than awkward: a `DeviceHandle`-shaped
    (registry.rs, Axis 3) `EventPusher` — device name + the same per-device
    `watch` cache sender used for `DevSource::CACHE` reads (Axis 3) + a
    cheap sender into the supplier task — handed to the author once (e.g.
    at `init_device`, stored as a struct field) and called from anywhere,
    sync or async, without going through that device's serialization-group
    mailbox at all. One necessary ergonomic honesty check against the
    "comfortable like Python" bar (docs/21): PyTango calls this directly as
    `self.push_change_event(...)`, no separate handle, since CPython's GIL
    plus a single-threaded device model make `self` always safely callable;
    ours is `self.events.push_change_event(...)` — one extra field hop, a
    real (small) cost of the actor model, not hidden.
    - `AttrSpec` (decision 4) gains `change_event`/`archive_event:
      EventPushMode` (`Off` default / `Auto` — decision 5's existing
      library-computed criteria / `Manual` — author-pushed only, library
      does no detection / `Both`) mirroring cppTango's two-bool
      `set_change_event(implemented, detect)`, and a `polled: bool` (default
      `true`) — `false` excludes the attribute from every poll-task
      device+period group (decision 5) entirely, matching cppTango's "Not
      Polled" attribute flag TangoTest itself uses for exactly this pattern.
    - `tango-zmq-events` needs a new supplier module (`wire.rs` gains
      encode-direction counterparts to its existing `parse_frames`/
      `decode_payload`; a new `supplier.rs`, `tokio`-feature-gated like
      `consumer.rs`, owns the PUB socket, timer-fires heartbeats, and
      accepts pushes over a channel) — this is real new crate work, not
      wrapping something already built, correcting Axis 1's crate table
      below.
    - Whether a manually-pushed value also updates the per-device cache
      `watch` (so a subsequent `DevSource::CACHE` read reflects it) should
      match cppTango's own behavior here — **not yet verified against
      source**, flag as a specific thing to check before implementing
      rather than assuming either answer.
    - **Amended, sixth pass**: `EventPusher` gains
      `push_change_events(name: &str, points: &[(SystemTime, AttrValue)])`
      — an author-ergonomics convenience (one call site, one error path)
      for delivering several already-known, individually-timestamped
      samples at once (TangoTest's own `gen_data()` regenerates many
      attributes per tick; a real hardware-scanning device might buffer
      several readings across a network hiccup and replay them on
      reconnect). It loops internally, sending one discrete wire event per
      point — **not** a new Tango event kind: stock Tango has no wire
      carrier for "one event, many timestamps," so a subscribed client
      receives exactly the same N separate events it would from N
      individual `push_change_event` calls. This is purely an author-side
      convenience, not a transport-level batching win (ZMQ PUB sends are
      still N discrete messages) — state that plainly rather than imply a
      throughput gain that isn't real. True batched delivery *to a UI* for
      graphing (many points arriving together, one render) already exists
      one layer up, in `tango-webview`'s `EventHub` — see the sixth-pass
      revision above; this method is not that, and doesn't need to be.
15. **`AttrSpec`'s declarative fields (decision 4) and decision 14's
    `polled`/`change_event`/`archive_event` are compiled-in defaults, not
    final configuration — the Database can and normally does override
    them, per-class then per-device, at registration time, with no author
    code involved.** Verified against real TangoTest (all 70 attributes
    "Not Polled" in source, per the fifth-pass revision above) rather than
    assumed. `tango-server`'s `device_class.rs`/`attribute.rs` (Axis 1)
    must, at startup, call `tango-client::db::Database::
    get_class_attribute_property` then `get_device_attribute_property`
    (class-level first, device-level override second — the exact precedence
    decision 4 already fixed for command lookup, reused a third time, not
    a new rule) and merge the result over each attribute's compiled
    `AttrSpec` before it goes live. This covers three property families
    uniformly:
    - **Alarm thresholds + RDS** (`min_alarm`/`max_alarm`/`min_warning`/
      `max_warning`/`delta_t`/`delta_val`) — Axis 1's `attribute.rs`
      already said "alarms incl. RDS," this decision just names the
      mechanism explicitly instead of leaving it implicit.
    - **Event criteria** (`abs_change`/`rel_change`/`archive_abs_change`/
      `archive_rel_change`/`event_period`/`archive_period`) — genuine
      per-attribute DB properties, not compiled constants, merged the same
      class-then-device way.
    - **Polling on/off + period** — sourced from the DServer's own
      `polled_attr` device property (a list of attribute-name/period
      pairs), not `AttrSpec.polled` alone; `registry.rs` reads it at
      startup to decide which `PollTask`s to spawn, and the admin polling
      commands (`AddObjPolling`/`RemObjPolling`/`UpdObjPollingPeriod`/
      `StopPolling`, part of `admin.rs`'s command table) must be able to
      spin `PollTask`s up/down live — the "Risks" section already flagged
      budgeting for periods changing at runtime; this decision is what
      that risk is actually *for*.
    - **Amends decision 2 a third time**: DB property overlay needs
      `tango-client::db`, and `tango-client` is tokio-only (docs/18 decision
      1) — so any device reading its config from a real Database (which
      S6/S7's own DB-registration checkpoints already treat as normal, not
      exceptional) needs the `tokio` feature too. Combined with decision 2's
      forwarded-attribute caveat and decision 14's event-publishing caveat,
      the genuinely tokio-free blocking case narrows to: no forwarded
      attributes, no configured events, and no real Database at all — an
      isolated raw-IOR fixture (S3's own scenario), not a mainstream
      deployment shape. State this plainly rather than let three separate
      narrow-but-additive caveats read as three independent edge cases.
16. **`ZmqEventSubscriptionChange` (the admin command every subscription
    goes through) validates against decision 14/15's own state before
    accepting a subscription — and there is no synthetic "current value"
    push anywhere in the path.** Verified directly against vendored
    cppTango (`DServer_event.cpp::event_subscription`, not assumed by
    analogy): subscribing to a change/archive/alarm event throws
    `API_AttributePollingNotStarted` unless the attribute is already polled
    (decision 15) or configured for manual push (decision 14's
    `EventPushMode::Manual`/`Both`) — subscribing never implicitly starts
    polling on an attribute's behalf. Change/archive subscription on
    non-exempt types (anything but `state`/`string`/`boolean`/`encoded`/
    `enum`) additionally throws `API_EventPropertiesNotSet` if neither
    `abs_change` nor `rel_change` has ever been set (decision 15's
    DB-sourced criteria). `admin.rs`'s handling of this command needs both
    checks, reading the target device's `AttrSpec` (post-DB-overlay) —
    neither existed anywhere in this doc before now. Separately and
    importantly: the function's real body is pure validation and
    bookkeeping (`store_subscribed_client_info`, event-counter init, socket
    setup) — **no read, no push, nothing resembling "send the client the
    current value now."** A client wanting "the last value" reads it with
    an ordinary `read_attribute` *before* subscribing; the event channel
    only ever carries future changes. This is exactly the split docs/22
    independently designed (`AttributeInfo.current` vs.
    `Subscription.attributeEvents`) for unrelated reasons — no new server
    mechanism needed for "forms need the last value," and it would have
    been a mistake to add one.
17. **`tango-server` does not serve historical data — this is `tango-pump`'s
    `TimescaleDB` output leg's job (docs/19), read back via docs/22's
    `AttributeInfo.history`, neither built yet.** Not a new mechanism, a
    boundary statement: added so a reader of this doc alone doesn't wonder
    whether the device or the admin device should keep its own history
    buffer. See the Recognized-gaps table below for the row.

## Recognized gaps — will not build, called out on purpose

| Gap | Why | Disposition |
|---|---|---|
| ZMQ PGM/EPGM multicast | needs libzmq (FFI); pure-Rust `zeromq` has no PGM transport | permanent unless no-FFI decision reopens |
| `NotifdEventSupplier` (legacy CORBA Notification Service events) | cppTango itself treats it as best-effort — constructed defensively, silently disabled if no daemon is reachable at startup; ZMQ has been the de facto only transport in the field for years | skip entirely |
| Windows service/eventlog/window-handle code (`NTService`/`NTEventLogger`/`w32win`) | not a deployment target | skip |
| Legacy `Trace*` admin commands (`SetTraceLevel`/`GetTraceLevel`/…) | dead upstream too — compiled, registered nowhere, throw `API_DeprecatedCommand` if somehow reached | don't port even the stub |
| `EncodedAttribute` JPEG encode/decode | needs libjpeg or a pure-Rust JPEG crate; codec dependency not decided | defer; ship raw (uncompressed gray8/gray16/rgb24) first |
| SIGHUP special behavior | cppTango installs it as an "auto signal" but the handler thread explicitly no-ops on it (prevents default terminal-hangup kill, does nothing else — no config-reload) | match cppTango: install, no-op; revisit only if config-reload is wanted later (deliberate divergence point, flagged) |
| Historical ("go back in time") attribute reads | not a `tango-server` concern at all — cppTango deployments pair with a separate HDB++-style archiver for exactly this reason | answered by `tango-pump`'s Timescale `BatchOutput` (docs/19) + docs/22's `AttributeInfo.history`, neither built yet — `tango-server` itself never keeps history (decision 17) |

**Reviewed and moved from "deferred" to in-scope on explicit sign-off** (the
first draft had unilaterally deferred these despite the "full coverage"
instruction — see Task S12/S13): OpenTelemetry admin commands (17 of them —
Start/StopTelemetry, tracing/logging endpoint add/remove/get/set,
`IsTelemetryEnabled`) and Sub-device diagnostics (`SubDevDiag`/
`QuerySubDevice` — bookkeeping of which devices an internal `DeviceProxy`
talked to, via the same thread-local associated-device mechanism forwarded
attributes already need).

## Axis 1 — crate placement

```
tango-server/      NEW  L3  runtime            deps: tango-cdr, tango-types,
                                                      tango-giop, tango-server-api,
                                                      tango-zmq-events (feature "tokio" —
                                                      supplier side is NEW work in that
                                                      crate, not an existing wrap, decision 14),
                                                      tango-client (feature "tokio"
                                                      only — forwarded attrs + sub_dev_diag)
├── src/acceptor.rs     sans-io: accept-loop state machine, object_key routing
├── src/blocking.rs     feature-free: std::net driver over acceptor.rs (no forwarded
│                       attributes / sub_dev_diag under this driver — see decision 2)
├── src/tokio.rs        feature "tokio": tokio driver over the same acceptor.rs
├── src/device.rs       LOW-LEVEL author trait (DeviceImpl's real virtual surface) +
│                       DeviceActor, incl. add_attribute/remove_attribute/add_command
│                       (decision 11) — the compile target `tango-server-macros`
│                       expands into (decision 13); hand-writable directly too
├── src/device_class.rs class-level spec: command/attribute/pipe factory, run once;
│                       also where SerialModel grouping (BY_DEVICE/BY_CLASS/BY_PROCESS)
│                       is chosen (decision 3)
├── src/dispatch.rs     DeviceClass::command_handler equivalent: name lookup
│                       (class table → per-device dynamic table), always_executed_hook,
│                       is_allowed, locking check, blackbox log — the one choke point
├── src/admin.rs        DServer: second served device, its own command table
├── src/locking.rs      device lock state + AllowedCmd bypass + lease expiry
├── src/blackbox.rs     structured ring; projects to wire strings for the BlackBox cmd
├── src/attribute.rs    Attribute/WAttribute runtime: config, alarms (incl. RDS),
│                       memorized persist/restore
├── src/pipe.rs         thin — no alarms, no memorization, far smaller than attribute.rs
├── src/polling.rs      one task per device+period group; read(batched)+cache+detect+
│                       push in one tick (decision 5)
├── src/events.rs       thin glue over tango-zmq-events' supplier side (new work,
│                       decision 14, not an existing wrap): per-attribute
│                       change/archive/periodic criteria for polled attributes
│                       (decision 5), heartbeat gating, PLUS the author-facing
│                       EventPusher handle (push_change_event/push_archive_event/
│                       push_event/push_data_ready_event/push_pipe_event) for
│                       manually-pushed, optionally not-polled attributes
├── src/forwarded.rs    FwdAttribute equivalent, holds a tango_client::DeviceProxy
│                       (feature "tokio")
├── src/dev_intr.rs     interface-change debounce (one-shot task per change episode)
├── src/sub_dev_diag.rs thread-local associated-device tracking (feature "tokio" —
│                       same internal-DeviceProxy mechanism as forwarded.rs),
│                       QuerySubDevice admin command
├── src/telemetry.rs    OpenTelemetry admin command surface (Start/StopTelemetry,
│                       tracing/logging endpoint get/set/add/remove, IsTelemetryEnabled)
└── src/registry.rs     the Util cure: class table + device-instance handles +
                         poll-task handles; owned, not borrowed-pointer, no ORB/engine

tango-server-macros/  NEW  L3  proc-macro   deps: none beyond syn/quote/proc-macro2
                                             (HIGH-LEVEL author API, decision 13)
├── src/device.rs       #[tango_server::device] on the impl block
├── src/attribute.rs    #[attribute] on a method/field — dtype/access/label/unit/
│                       alarm thresholds as macro args, PyTango-HLAPI-shaped
├── src/command.rs      #[command] on a method — dtype_in/dtype_out inferred from
│                       the signature where unambiguous, override-able otherwise
└── src/property.rs     device_property!/class_property! helpers
    all four expand to calls into tango-server's own device.rs/device_class.rs
    builder API — no parallel runtime, purely source-level lowering (decision 13)
```

A separate crate because Rust proc-macros must live in their own
`proc-macro = true` crate — unlike PyTango, where the decorator and the
runtime it targets can share one module.

`tango-giop` gains nothing new here beyond what already exists
(`parse_request`/`frame_dispatch`) — the accept/route/reply *loop* is
`tango-server`'s own sans-io core, not a `tango-giop` concern, exactly as
`tango-iiop`'s `connection.rs` (client-side framing loop) is not in
`tango-giop` either.

## Axis 2 — the choke point: `dispatch.rs`

Mirrors docs/18 decision 5 (one op-matrix choke point) on the server side.
Concretely reproduces `DeviceClass::command_handler`'s real sequence, minus
the C++-specific parts we don't need:

```rust
fn dispatch_command(dev: &mut DeviceState, class: &DeviceClassSpec,
                     cmd: &str, argin: TangoAny, ctx: &RequestCtx)
    -> Result<TangoAny, DevFailed>
{
    blackbox::log(dev, cmd, ctx);                       // ClntIdent, at the boundary
    locking::check(dev, cmd, class, ctx)?;               // skipped for state/status;
                                                          // AllowedCmd bypasses even locked
    let spec = class.commands.get(cmd)
        .or_else(|| dev.dynamic_commands.get(cmd))       // two-tier lookup
        .ok_or(api_command_not_found(cmd))?;
    dev.always_executed_hook()?;                         // once, before the command body
    if !(spec.is_allowed)(dev, &argin) { return Err(api_command_not_allowed(cmd)); }
    (spec.execute)(dev, argin)
}
```

Attribute read/write dispatch is the same idea over a batch instead of one
name — `always_executed_hook()` once per call, `read_attr_hardware()` once
for the whole batch of non-state/status attributes, then per-attribute
read/alarm-check/error-collection so one function serves every wire version
(our version already collapses this further via the canonical facade —
`tango-server-api`'s `Facade<D>` already *is* the "one function, N
projections" idea; `tango-server`'s job is filling in what the facade calls
into, not re-inventing it).

### `always_executed_hook` — exact semantics

Named twice above (decision 8's trait surface, the `dispatch_command`
sketch) but never pinned down. Per cppTango's own
[device-server-writing tutorial](https://tango-controls.readthedocs.io/en/latest/Tutorials/device-server-writing.html):
"this method gives the programmer a hook where he/she can program some
mandatory action which must be done before any command execution" — the
canonical use is a hardware round-trip to refresh state *before* anything
else (including `is_allowed`, which usually reads `self.get_state()`) looks
at that device.

- **Cardinality: once per top-level call, not once per command/attribute.**
  For `command_inout`, once, before that one command's `is_allowed`. For
  `read_attributes`/`write_attributes`, once for the *whole batch* — strictly
  coarser than `read_attr_hardware` (which is once per batch too, decision
  5) since the hook runs even before hardware-batch dispatch begins.
- **Ordering, matching the `dispatch_command` sketch above exactly**:
  blackbox log → locking check (decision 7) → name resolution (two-tier
  lookup, decision 4) → `always_executed_hook()` → per-target `is_allowed`
  → `read_attr_hardware`/execute → per-attribute read/write bodies. The
  hook only fires *after* resolution succeeds — an unknown command/attribute
  name never reaches it, matching cppTango's own "called after
  `command_handler()` finds the command" ordering. It fires unconditionally
  once resolution succeeds, regardless of which specific target was found —
  it is not itself gated by `is_allowed` or by locking (those come after).
- **Error behavior**: a `DevFailed` raised here aborts the entire call
  before `is_allowed`, `read_attr_hardware`/execute, or any per-attribute
  body runs — no partial per-attribute results, the same all-or-nothing
  short-circuit `dispatch_command`'s `?` operator already gives every
  earlier step.
- **Concurrency placement**: runs inside the owning actor's mailbox turn
  (decision 3) — the same serialization unit as everything else dispatched
  to that device (or, under `BY_CLASS`, that whole class). A slow hook body
  is exactly the "slow call blocks every sibling in the group" risk already
  flagged in Risks below for `BY_CLASS`, just guaranteed to run on *every*
  call rather than occasionally — budget it as cheap by construction, not
  as a place to put a real I/O round-trip with unbounded latency.
- **Polling interaction, and the sharpest edge**: because polling reuses
  the exact `read_attributes` path (decision 5's whole point — polled and
  live reads can never diverge), the hook fires on every poll tick too, at
  that group's configured period, stacked on top of however often live
  clients call in. This is intentional — cppTango's `poll_attr()` goes
  through the identical call path — but it means a hook written assuming
  "runs once per user-initiated call" will instead run at poll frequency
  for any polled attribute on that device, on top of live traffic. Document
  this on the `Device` trait's `always_executed_hook` method itself, not
  just here, since it's the one piece of the author-facing contract that
  changes behavior based on a *server-side config choice* (polling being
  enabled at all) the hook's own author may not control.

## Axis 3 — the runtime: actor-per-device + supporting tasks

```rust
struct DeviceState {
    author: Box<dyn Device>,         // author's struct behind the trait
    dynamic: DynamicTable,           // per-instance add_attribute/add_command overrides
    cache: watch::Sender<AttrSnapshot>,  // poll_mon equivalent — always per-device,
}                                         // regardless of SerialModel grouping below

struct SerializationGroup {
    class: Arc<DeviceClassSpec>,     // shared, built once; also carries the chosen
                                      // SerialModel grouping (decision 3)
    devices: HashMap<DeviceId, DeviceState>,  // 1 entry if BY_DEVICE, N if BY_CLASS,
                                               // every device in the process if BY_PROCESS
    mailbox: mpsc::Receiver<(DeviceId, Request, oneshot::Sender<Reply>)>,
}
// mailbox.recv() loop = automatic serialization at whatever granularity this
// group owns — BY_DEVICE groups own one DeviceState each (the common case);
// BY_CLASS groups own every instance of that class, so two devices sharing a
// bus can never issue conflicting hardware calls, by construction, with no
// explicit lock. A read with DevSource::CACHE never touches any mailbox at
// all — it reads that device's own `watch` snapshot directly.

struct PollTask {
    target: DeviceHandle,             // mailbox sender (to this device's group) +
                                       // this device's cache watch, cloned cheaply
    group: Vec<PolledAttr>,           // every attribute on this device sharing one period
    period: Duration,
    rings: HashMap<AttrName, PollRing>,   // one small history buffer per attribute
    criteria: HashMap<AttrName, ChangeCriteria>,
}
// tick(): send ONE batched read_attributes-shaped request (all names in
// `group`) into target's mailbox (same path a real client uses, and the
// same batching contract read_attr_hardware expects) -> store each result
// into its own ring + publish to the shared per-device cache watch ->
// evaluate criteria per attribute -> push events for whichever met theirs.
// One task per device+period group, not per attribute (decision 5) and not
// per cppTango poll-thread-pool-slot — cheap enough on tokio that the
// load-balanced pool isn't needed.
```

The admin device (`DServer`) is just another `DeviceActor` with a different
`DeviceClassSpec` — its command table (corrected against the actual
`DServerClass::command_factory`, which is longer than our docs/16 summary
had it: it includes `EnableEventSystemPerfMon`, `GetLoggingTarget`,
`IsTelemetryEnabled`, and four incremental telemetry endpoint add/remove
commands beyond plain get/set) is data, not new dispatch machinery.
`registry.rs` holds the class table (`Arc<DeviceClassSpec>` per class,
built once) and every live device's `DeviceHandle` (mailbox sender + cache
watch) — this is the entire cure for `Util`: no ORB, no borrowed pointer
into someone else's class list, just owned handles.

## The authoring CLI (`tango-server-cli`)

A `device.toml` manifest is the class-level spec, source of truth for
everything the CLI can regenerate:

```toml
[server]
class = "TangoTest"
instance = "test"

[[attributes]]
name = "double_scalar"
type = "double"
format = "scalar"
writable = "read_write"
memorized = true

[[commands]]
name = "Echo"
in_type = "DevString"
out_type = "DevString"
```

Subcommands: `tango-server-cli new <class> --path <dir>` scaffolds a crate
(`Cargo.toml` depending on both `tango-server` and `tango-server-macros`, a
`device.toml`, and a generated `src/generated/device_hl.rs` — **retargeted
by decision 13**: a struct annotated with `#[tango_server::device]`/
`#[attribute]`/`#[command]`, the high-level shape, not a direct low-level
`DeviceClassSpec` builder call — plus a sibling `src/device.rs` with stub
read/write/command bodies the generator never touches, same split as
before, one level higher);
`add-attribute`/`add-command`/`add-property` append to the manifest and
regenerate `src/generated/device_hl.rs` (never hand-edited — same
convention as every other generated file in this workspace) plus,
idempotently, a stub method in `src/device.rs` if one doesn't already exist
for the new name. `tango-server-macros` (Axis 1) is what actually lowers
`device_hl.rs` to the low-level `DeviceClassSpec`/`Device` trait shape at
compile time — the CLI itself only ever emits and diffs the high-level
file, never touches the low-level builder API directly. A `check` mode
mirrors `scripts/check_rust_regen.sh` (docs/17 §"Regen-idempotence guard"):
edit the manifest, regenerate, assert `git diff --exit-code` on the
generated file.

## Task breakdown (sequencing sketch — not started)

Each task should leave the tree green, mirroring docs/17/18's convention.
This is a plan for later approval, not a commit to start now.

| # | Task | Exit criterion |
|---|---|---|
| S0 | `tango-server` skeleton: `acceptor.rs` sans-io + `blocking.rs` driver; a single hardcoded device answering ping/state/status/`_get_name` over real TCP, advertising `Device_6` (decision 12). | our own `tango-client` round-trips against it |
| S1 | `device.rs` author trait + `SerializationGroup`/`DeviceState` (decision 3, `BY_DEVICE` grouping only for now) + `device_class.rs` factory (command table only) + `dispatch.rs` choke point. | live `command_inout` round-trip, two-tier lookup unit-tested |
| S2 | `attribute.rs` (config, read/write, alarms incl. RDS) wired through the existing `TangoDevice` facade from `tango-server-api`, plus the DB property overlay (decision 15 — class-then-device attribute property merge over compiled `AttrSpec` defaults, via `tango-client::db::Database`). | live read/write/`get_attribute_config_5` against our own client; separately, a DB-set alarm threshold/label overrides the compiled default and is visible in `get_attribute_config_5`'s reply |
| **S3** | **Live interop checkpoint 1**: a real PyTango `DeviceProxy` (via a raw `corbaloc`/IOR string, no DB needed yet) connects to our running server and does ping/read/write on a plain attribute. | a real PyTango client, not just our own `tango-client`, round-trips successfully |
| S4 | `tokio.rs` driver over the same acceptor core; `registry.rs` (class table + device handles). | same S0–S3 proofs pass under both drivers |
| S5 | `locking.rs` (+ `AllowedCmd` bypass) and `blackbox.rs`. | live lock/unlock/write-refused, BlackBox command returns rendered lines |
| S6 | `admin.rs` (DServer) with the corrected full command table; DB self-registration by calling `tango-client`'s existing `db.rs`/`register` ops on itself; `ZmqEventSubscriptionChange` validation (decision 16 — polled-or-manual-push check, event-criteria-set check). | server registers in a live Database, admin device resolves and answers `DevPollStatus`/`QueryDevice`; separately, subscribing to change events on an unpolled, DB-unconfigured attribute is refused with `API_AttributePollingNotStarted`, and succeeds for a manual-push attribute |
| **S7** | **Live interop checkpoint 2**: PyTango (and, if available, Jive) resolves our device **by name** through the real Database and does a full browse (needs admin device + `get_attribute_config_5` + DB export, matching the Elixir server's own MS3/full-Jive-browse milestone). | a real stock client browses/reads/writes our device by name, not by raw IOR |
| S8 | `tango-zmq-events` supplier module (encode-direction `wire.rs` + `supplier.rs`, decision 14 — new crate work, not a wrap) + `polling.rs` (one task per device+period group, batched read, decision 5) + `events.rs` (heartbeat + change/archive/periodic for polled attributes, plus the `EventPusher` manual-push handle). | live: our own `tango-client` subscribes and receives a change event sourced from a poll tick; a device with 2+ attributes sharing a period is proven to issue one batched read, not N; separately, a `polled: false` attribute pushes a manual change event with an author-supplied timestamp and a subscribed client receives it, exercising the same non-polled path TangoTest's `long_scalar_ts_past`/`_future` use |
| S9 | Memorized attributes (persist-on-write, two-path restore: full boot vs. `Init`). | live: value survives a simulated restart via DB property round-trip |
| S10 | `BY_CLASS` grouping (decision 3): a second class whose devices share one `SerializationGroup`. | live: two device instances of that class, concurrent mutating calls demonstrably serialize against each other, not just against themselves |
| S11 | `forwarded.rs` (real internal `tango-client::DeviceProxy` to a root device, config sync via `ATTR_CONF_EVENT`, event re-forwarding, cycle detection). Requires `tokio` feature (decision 2). | live: read/write/subscribe through a forwarding device reaches the real root; forwarding cycle rejected with the right error |
| S12 | Dynamic attribute/command runtime API (decision 11): `add_attribute`/`remove_attribute`/`add_command(device_level)` on the author trait. | live: a device adds an attribute inside `init_device` and a client reads it without any manifest entry for it |
| S13 | `telemetry.rs` admin commands (Start/StopTelemetry, tracing/logging endpoint get/set/add/remove, `IsTelemetryEnabled`) — scoped into v1 per sign-off. | admin commands round-trip; scope limited to command surface, not a full OpenTelemetry exporter integration unless separately requested |
| S14 | `sub_dev_diag.rs` (thread-local associated-device tracking, `QuerySubDevice`) — scoped into v1 per sign-off, reuses the internal-`DeviceProxy` hookup point forwarded attributes (S11) already needs. | live: a device that internally calls another device via `tango-client` shows up in `QuerySubDevice`'s reply |
| S15 | `tango-server-macros` (decision 13): `#[device]`/`#[attribute]`/`#[command]` expanding to the low-level `DeviceClassSpec`/`Device` trait API from S1–S2. | a hand-written macro-annotated struct produces an identical class spec + dispatch behavior to the equivalent hand-built low-level version from S1–S2, proven by running the same S0–S3 checks against both |
| S16 | `tango-server-cli` (manifest + codegen onto the S15 macro layer + regen-idempotence guard, per decision 10's retarget). | scaffolds a device crate (depending on both `tango-server` and `tango-server-macros`) that builds and passes S0–S2-equivalent tests |
| S17 | Docs sync: docs/16 §B → module map (mirroring docs/17's client table), docs/15 gap table server rows. | docs match tree |

## Risks

- **`BY_CLASS` grouping is new, untested-in-anger territory** — one actor
  owning N devices' state means a slow/misbehaving command on one device
  in the group blocks every sibling device in that class until it returns.
  This is cppTango's own real trade-off for `BY_CLASS` (a monitor shared
  across the class has the identical property), not a new risk we're
  introducing, but it deserves a timeout/budget on mutating calls inside a
  shared group from the start rather than discovering it under load.
  `always_executed_hook` (Axis 2) sharpens this specifically: it runs
  unconditionally on *every* call including every poll tick, so a hook
  written with real hardware I/O in it is the most likely single place to
  trip this risk in practice — worth an explicit cost budget/lint at
  authoring time, not just a runtime timeout.
- **Poll-task batching by device+period adds real scheduling complexity**
  cppTango's own `tune_list()`/late-poll-discard logic exists because this
  is genuinely fiddly at scale (many groups with different periods on one
  device, periods changing at runtime via `UpdObjPollingPeriod`). Budget
  design time for regrouping/rebalancing when a polled object's period
  changes at runtime, not just the steady-state case.
- **Multicast/notifd gaps could block interop** with deployments that
  specifically require them — expected to be rare (ZMQ unicast has been the
  default transport for years) but worth a documented, discoverable gap
  rather than a surprise.
- **Forwarded attributes create a real runtime dependency loop risk** — a
  forwarding device's internal `DeviceProxy` talking back into our own
  connection registry needs the same cycle-detection cppTango does
  (`RootAttRegistry::check_loop`, reading the root's own `__root_att`
  property) — must not be skipped as "just a detail."
- **Two-tier command/attribute lookup order must match cppTango exactly**
  (class-level first, then per-device dynamic) — getting this backwards
  would let a dynamic command silently shadow a class-defined one, which is
  not how any real client expects a device class to behave.
- **Stock-client checkpoints (S3, S7) may surface protocol gaps not visible
  from our own client** — exactly what happened in the Elixir server's own
  history (IOR/GIOP version negotiation, admin `type_id`). Budget real time
  for these, don't treat them as pro-forma boxes to check.
- **The event-supplier side of `tango-zmq-events` is undiscovered scope, not
  a wrap** — found fourth-pass, via docs/21's TangoTest exercise rather than
  the original source review: that crate today is consumer/decode-only
  (`wire.rs`'s `parse_frames`/`decode_payload`, `consumer.rs`'s SUB-side
  subscribe). Encode-direction wire functions and a PUB-side driver are real
  new work (decision 14), budget it as such in S8 rather than treating
  `events.rs` as "thin glue over something that already exists."
- **cppTango source version wasn't pinned** — the vendored source used for
  this research is one specific checkout; findings like the corrected
  admin command list or the 17-command telemetry surface should be treated
  as "true for that snapshot," and spot-checked against whatever cppTango
  version any real interop target actually runs if a discrepancy shows up.
