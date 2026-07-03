# Client runtime plan — op matrix, tokio drivers, ZMQ events, queue-drain

The plan for the layer docs/17 deliberately deferred: the `DeviceProxy` op
matrix (docs/16 §A), the async runtime under it, and ZMQ event subscription.
Companion to docs/16 (what functions exist) and docs/17 (which crate owns
each layer): this doc fixes *how the runtime is shaped* so that neither the
proxy nor any crate grows into cppTango's god objects. Compiled 2026-07-03.

## The god objects we are designing against

cppTango concentrates the client in two places, and they are different
diseases with different cures:

- **`DeviceProxy`** — ~100 methods on one class. docs/16 already showed this
  is shallow: nearly every method is (a) a wire op we marshal, (b) a
  `command_inout` on the **admin device**, or (c) a delegation to the
  **Database**. That is a file-organization problem → axis 2 below.
- **`ApiUtil`** — the process singleton (ORB + async engine + event
  consumers + callback threads). The cure is noticing how little genuinely
  needs process-wide sharing: the ORB is tango-iiop, the async engine is
  tokio, and the only true shared resource is **one ZMQ SUB socket pair per
  remote server**, shared by every subscription to that server → axis 3.

## Decisions (fixed)

1. **Tokio-only drivers.** Sans-io cores stay dependency-free (that is where
   runtime-agnosticism already lives — docs/17 decision 2); every file that
   does I/O or spawns depends on tokio behind a `tokio` cargo feature. A
   future async-std/smol/embassy driver is another sibling file over the
   same state machines, not a trait abstraction designed today.
2. **ZMQ dependency: `zeromq` (pure Rust).** Async-native, keeps the
   workspace C-free. The event *wire* is a sans-io module golden-tested
   against BEAM captures, so the socket crate is swappable if `zeromq`
   disappoints; only `consumer.rs` would change.
3. **Shared state: hidden per-process registry.** A lazy `OnceLock` registry
   inside tango-client mapping server endpoint → event-consumer handle.
   `DeviceProxy::new(addr)` stays the whole public API. This is *not* an
   ApiUtil: it holds consumer handles and nothing else — no ORB, no async
   engine, no connection pool (connections are per-proxy).
4. **Push and pull collapse into one stream type; channels replace both
   `CallBack` and the mutex-guarded `EventQueue`.** Awaiting the stream is
   callback mode; non-blocking `drain()` is pull mode (§5). No `CallBack`
   trait, no user-visible locks, single-writer buffers.
5. **Op-matrix discipline: one choke point.** Every op is
   `encode args → invoke(op, body, min_idl_version) → decode reply` through
   one private method; op files contain zero I/O and zero connection logic
   (§2). This is the rule that keeps `ops/` from re-growing the god struct.
6. **One SUB socket pair per process, topic-routed — the cppTango
   `ZmqEventConsumer` topology.** ZMQ SUB sockets connect to many
   publishers; routing is topic-prefix subscription (the
   `tango://host:port/dev/attr.idlN_change` URIs proven in docs/04), and
   since ZMQ 3.x the filter propagates publisher-side, so unrequested
   events never cross the network. Every subscription returns a
   **`SubscriptionId`** (generational slot-map key) carried on each
   delivered event — O(1) lookup of the owning queue/state in large-array
   scans, no string matching. Topics are refcounted: N subscriptions to
   one attribute are one wire subscription, fanned out in-process.
7. **Connections are shared per endpoint, not per proxy.** GIOP already
   multiplexes — `request_id` per in-flight call, object key per request
   (our sans-io `submit_request` signature) — and Tango servers commonly
   host many devices, so a per-proxy connection would multiply TCP
   connections by device count. Worse, the cost lands server-side: omniORB
   servers default to thread-per-connection, so every idle client
   connection is a live thread in someone's device server. A process with
   5000 proxies across 100 servers holds ~100 connections, matching what
   omniORB-based cppTango clients do. This requires each `DeviceProxy` to
   hold its own claim on the shared actor for its own lifetime, not just
   for the duration of one call (docs/18b, C5): `device_proxy.rs`'s `conn`
   field caches a `ConnectionHandle`, populated lazily and evicted only on
   a connection-level error. A proxy used once and dropped still frees its
   connection immediately via the registry's `Weak` reaping below — this
   only matters for a proxy an application holds onto and reuses, which is
   the pattern the "~100 connections" framing above already assumes.

## Axis 1 — crate placement (wire vs. driver vs. ergonomics)

No new "runtime crate": the runtime is thin once the sans-io cores exist,
and docs/17 already reserved the homes. The tango-iiop discipline repeats in
every crate: **wire logic is a fixture-testable state machine; exactly one
file per crate touches a socket.**

```
tango-iiop        + src/tokio.rs   feature "tokio": AsyncTcpChannel driving the
                                   SAME sans-io ClientConnection; blocking.rs sibling
tango-zmq-events  NEW crate
                  ├── src/wire.rs      sans-io: 3/4-frame layout, endian byte,
                  │                    ZmqCallInfo CDR, 0xDEC0DEC0 + offset-8 body,
                  │                    topic naming, 10 event kinds (incl. alarm).
                  │                    deps: tango-cdr, tango-types only
                  └── src/consumer.rs  feature "tokio": the per-server consumer
                                       actor; the only file importing `zeromq`
tango-client      ergonomics layer; grows deps: + tango-zmq-events, tokio
tango-db          LATER: promoted out of tango-client::db when it grows
```

Boundary rule for tango-zmq-events: it knows nothing about `DeviceProxy` or
the admin device. It takes endpoints + topics and emits decoded events
(heartbeat loss included, as data). Rendezvous, subscription lifecycle, and
resubscribe policy live in tango-client, which is the layer that can issue
admin `command_inout` calls.

## Axis 2 — inside tango-client: one file per docs/16 §A group

Rust impl blocks span files — the exact tool for a wide-but-shallow API:

```
src/
├── device_proxy.rs   the handle: identity + Arc<ConnectionHandle> + construction
│                     (today's file, stays this size)
├── tango_host.rs     (exists)
├── connection.rs     the connection ACTOR (§3)
├── admin.rs          AdminDevice(DeviceProxy) newtype    — mirrors Tango.AdminDevice
├── db.rs             Database wrapper: DbDatum ⇄ Any +
│                     command vocabulary                  — mirrors Tango.Db
├── events.rs         subscribe API, rendezvous, registry,
│                     EventStream/EventSink (§4–5)        — mirrors Tango.Event
└── ops/              one file per docs/16 §A row, each `impl DeviceProxy`:
    info.rs       ping/state/status/info/description/adm_name/import_info/...
    command.rs    command_inout, command_query, command_history
    attribute.rs  read/write/write_read, attribute config, history
    pipe.rs       read/write/write_read pipe, pipe config
    polling.rs    thin: forwards to AdminDevice (AddObjPolling, ...)
    locking.rs    thin: forwards to AdminDevice (LockDevice, ...)
    logging.rs    thin: forwards to AdminDevice (AddLoggingTarget, ...)
    properties.rs thin: forwards to db.rs (DbGet/Put/DeleteDeviceProperty)
```

- The choke point (decision 5) does version-guarding via the existing
  `require_version` and talks only to the connection handle. Each op's
  encode/decode helpers are pure and unit-testable against fixtures with no
  socket — the sans-io discipline propagated up one layer.
- `polling.rs`/`locking.rs`/`logging.rs` get **no plumbing of their own**:
  they are `command_inout` on `dserver/<exec>/<inst>` via the `AdminDevice`
  newtype (~30 lines each). `properties.rs` delegates to `db.rs`.
- `AttributeProxy` and `Group` (fan-out = `join_all` over proxies) are later
  modules layered on `DeviceProxy`. cppTango's `*_asynch`/`*_reply`/
  `CallBack` calling convention collapses into the async surface entirely
  (docs/17 already fixed this).

## Axis 3 — the runtime: two actor kinds, a translation of the BEAM tree

The Elixir runtime already decomposed this problem: `Tango.Transport`
(socket loop), `Tango.Event`/`ZmqBridge` (consumer), `Tango.EventBus`
(fan-out). The tokio translation is mechanical — GenServer → task + mpsc:

### 1. Connection actor (tango-client/src/connection.rs)

One tokio task per **remote endpoint** `(host, port)` — not per proxy
(decision 7) — owning the `TcpStream` and the sans-io `ClientConnection`,
found lazily via the registry. Requests arrive on an mpsc channel carrying
the object key and a `oneshot` reply sender; the select-loop feeds socket
bytes to `handle_input` and resolves oneshots by `request_id`. Many devices
on one server share the connection correctly because GIOP carries the
object key per request. `DeviceProxy` holds a cheap clonable
`ConnectionHandle`; lazy-connect and reconnection live here and nowhere
else. Per-proxy settings stay per-proxy because they were per-*request*
mechanics all along: `set/get_timeout_millis` is a `tokio::time::timeout`
around the oneshot; `set/get_transparency_reconnection` decides whether
*this proxy's* invoke triggers reconnect-and-retry.

Named trade-off: omniORB servers are thread-per-connection, so requests
sharing one connection serialize server-side (a slow command to one device
delays its neighbors on the same server). cppTango has the same issue and
stripes over a small pool (omniORB's `maxGIOPConnectionPerServer`,
single-digit default). Same seam here: the endpoint actor may own K striped
connections behind one handle — first pass K=1; the knob is a follow-up
that changes nothing outside connection.rs.

### 2. Event consumer actor (tango-zmq-events/src/consumer.rs)

**One per process** (decision 6 — the cppTango `ZmqEventConsumer` shape),
spawned lazily on first subscribe. It owns one event SUB socket and one
heartbeat SUB socket, `connect`ed to each publisher endpoint as rendezvous
results arrive, with ZMQ topic filters doing the selection
(publisher-side, so unsubscribed traffic never leaves the server). Inside:
a refcounted `topic → subscribers` slot map — first reference sets the ZMQ
`SUBSCRIBE` filter, last drop clears it; each subscriber entry is a
`SubscriptionId` + its buffer sender, and every delivered event is stamped
with that id. The socket pair is **moved into the actor task at spawn and
never shared** — everything else reaches it over channels. This is a hard rule, not a style choice: libzmq sockets are
not thread-safe (one thread at a time; migration requires a full memory
barrier), and while the pure-Rust `zeromq` crate has no C-library contract
(its sockets are plain Rust values, `&mut self` access, compiler-enforced
single user), sole-actor ownership is what keeps the `tmq`/libzmq fallback a
drop-in swap. Never `Arc<Socket>`, never a socket behind a lock. The actor
tracks
heartbeat liveness, decodes each frame once via `wire.rs`, and fans out
`Arc<EventData>` into subscription buffers (§5). Heartbeat loss is emitted
as an error-flagged event into the same buffers — consumers learn about
staleness the same way cppTango callbacks do, and tango-client's events
layer reacts by re-running the rendezvous (resubscribe), matching cppTango's
automatic reconnection.

### 3. Subscription flow (tango-client/src/events.rs)

`subscribe_event` = admin `ZmqEventSubscriptionChange` (`command_inout`
returning the `DevVarLongStringArray` of endpoints + topic — wire already
proven from the BEAM, docs/04) → lookup-or-spawn the process consumer →
`connect` its sockets to any new endpoints + register the topic (refcount,
`SUBSCRIBE` filter on first ref) → synchronously read the attribute once
and push it as the initial event (cppTango semantics) → return the stream,
whose `SubscriptionId` is also on every event it yields (`stream.id()`,
`ev.id`). Dropping the stream unsubscribes via a guard (last ref clears
the ZMQ filter); `EventConfirmSubscription` keep-alives ride a timer in
the consumer. Where cppTango returns a bare `int event_id` for both
unsubscribe and queue lookup, ownership covers unsubscribe and the
`SubscriptionId` covers lookup.

## The queue-drain model (§5) — pull mode without locks or callbacks

cppTango's pull mode (`subscribe_event(..., event_queue_size)` + `get_events`)
is an `omni_mutex`-guarded `EventQueue` filled by the callback thread. Here
the per-subscription buffer is a `tokio::sync::broadcast` channel — which
*is* a bounded drop-oldest ring over atomics, with a `Lagged(n)` signal when
a slow drainer misses events. The consumer actor is the single writer;
values are `Arc<EventData>` so fan-out is a pointer bump. One stream type
serves both cppTango modes:

```rust
let mut s = proxy.subscribe_event("double_scalar", EventType::Change, 1024).await?;
s.next().await        // "callback mode": a task awaiting the stream
s.drain()             // "pull mode": non-blocking → Drained { events: Vec<Arc<EventData>>, missed: u64 }
s.len() / s.is_empty() / s.last_event_date()
```

| cppTango pull API | here |
|---|---|
| `subscribe_event(..., queue_size)` | `subscribe_event(attr, type, capacity)` |
| `CallBack::push_event` | a task looping on `stream.next().await` |
| `get_events(id, &queue)` | `stream.drain()` |
| `event_queue_size` / `is_event_queue_empty` | `stream.len()` / `is_empty()` |
| `get_last_event_date` | `stream.last_event_date()` |
| silent overflow (ring drops oldest) | drop-oldest **plus** `missed` count reported on next drain |

**The large-array case** — hundreds of subscribed attributes drained by one
scan loop — gets a second shape so the caller drains once, not N times: an
`EventSink`, a single shared queue many subscriptions feed. Implementation:
a cloned bounded mpsc sender handed to each per-server consumer actor —
multi-producer / single-consumer, no mutex in the hot path, and the event's
source is free (the fully-qualified attribute name from the topic /
`ZmqCallInfo`):

```rust
let sink = EventSink::with_capacity(65_536);
let mut slots: SlotMap<SubscriptionId, AttrState> = SlotMap::new();
for attr in &attrs {
    let id = proxy.subscribe_event_into(attr, EventType::Change, &sink).await?;
    slots.insert_with_key(id, AttrState::new(attr));
}
for ev in sink.drain() {
    slots[ev.id].update(&ev);   // O(1) by SubscriptionId; ev.source (the
}                               // full attr name) is still there for logging
```

Overflow policy is honest rather than clever: per-subscription streams are
drop-oldest (broadcast ring, cppTango-compatible); the merged sink drops the
incoming event and bumps a `missed` counter when full (`try_send` — a full
sink must never stall the consumer actor, which is also carrying
heartbeats). Both surfaces report `missed` on drain. "Lock-free" here means
*no user-visible locks and single-writer state ownership* — the channels use
internal atomics/synchronization, which is the point.

## What the registry holds (and refuses to hold)

`OnceLock<Registry>` in tango-client: `Map<endpoint, ConnectionHandle>`
(decision 7) + the single process `ConsumerHandle` (decision 6) + the spawn
locks for lazy creation. Entries hold `Weak` handles: when the last
proxy/stream using an endpoint drops, its actor ends and the entry is
reaped — a process that
churns through proxies never accumulates dead tasks. Explicitly **not** in
it: the tokio runtime (the caller's), per-proxy settings (timeout, source,
reconnection — they live in the proxy), any codec state. The Database is
just another endpoint in the same maps. If a test needs isolation, both
maps key on endpoint — two tests hitting different TangoTest instances
never share state; that is enough until proven otherwise.

## Task breakdown

Continues docs/17's pattern; each task leaves the tree green. C = client
runtime.

| # | Task | Exit criterion |
|---|---|---|
| C0 | tango-iiop `src/tokio.rs` behind feature `tokio` (AsyncTcpChannel over the sans-io core); async twin of `live_invoke.rs` (env-gated). | async live `_is_a` NO_EXCEPTION |
| C1 | tango-client connection actor (per endpoint, registry + Weak reaping) + `invoke` choke point (version-gated); two proxies to one endpoint share the actor. | unit tests with a scripted local listener, incl. shared-endpoint case |
| C2 | First ops: `ops/info.rs` (`ping`/`state`/`status`/`info`) + `ops/command.rs` (`command_inout`); live-proven against TangoTest. Surfaced docs/18a (`TangoAny` decode needed to accept bare primitive TypeCodes). | live state/status/command round-trip |
| C3 | `db.rs`: `DbDatum ⇄ Any` + `DbImportDevice` decode → `new_by_name` completes (deletes `NameResolutionNotImplemented`). | `DeviceProxy::new("sys/tg_test/1")` live |
| C4 | `ops/attribute.rs` (`read_attributes_5`, `write_attributes_4`, `write_read`, config) + `ops/pipe.rs`. Closing `pipe.rs` needed the codegen `recursive_ref` gap closed first (`DevPipeDataElt` embeds itself via `DevVarPipeDataEltArray`) — not a deprecated corner as the generator's comments claimed; TangoTest serves two live pipes. | ✅ live read/write vs TangoTest matrix, incl. both TangoTest pipes |
| C5 | `admin.rs` + thin `polling.rs`/`locking.rs`/`logging.rs`/`properties.rs`. Surfaced docs/18b (`command_inout` needed cppTango's own version ladder — `command_inout_4`'s `ClntIdent` is what authorizes `LockDevice`, not connection history) and, along the way, a real connection-lifetime gap (`DeviceProxy` now caches its connection for its own lifetime instead of reconnecting every call, matching decision 7's own stated intent). | ✅ live poll_command/lock round-trip |
| C6 | tango-zmq-events crate: `wire.rs` sans-io + golden tests from BEAM captures (docs/04 corpus). Surfaced the cppTango ZMQ alignment quirk (below): the `0xDEC0DEC0` filler cppTango's C++ client shifts around in memory for its zero-copy pointer casts is irrelevant to a safe byte-cursor decoder — only the *logical* padding-strip matters, and it must handle both the 1-word (real cppTango, non-pipe) and 2-word (our own encoder) leftover shapes identically. Regression-tested with `double_scalar`/`double_spectrum` (8-byte-aligned) fixtures against both shapes. | ✅ frame decode matches BEAM-generated captures (`rust/fixtures/zmq_event_fixtures.json`, `scripts/gen_rust.exs`), 8 tests green |
| C7 | `consumer.rs` (zeromq; single socket pair, topic refcount + `SubscriptionId` routing) + rendezvous + `EventStream` (broadcast ring, drain/next/missed). `SubscriptionId` is stamped by the stream at consumption time, not baked into the broadcast payload — the actor decodes once per topic and every subscriber's receiver sees the identical `Arc<EventPayload>`, so N subscribers to one topic really do share one decode. Real cppTango `change` events against TangoTest's `double_scalar` fault `API_EventPropertiesNotSet` (no `abs_change`/`rel_change` configured), so the live proof subscribes `periodic` instead — `change`'s own wire path is identical and already covered by C6's fixtures. | ✅ live periodic event from TangoTest via `drain()` (`tests/live_events.rs`) |
| C8 | `EventSink` + large-array proof: N attributes → one sink, scan-loop drain, heartbeat-loss surfaced as error event. | live multi-subscription drain test |
| C9 | Docs sync: docs/15 gap table (events/client rows), docs/16 §A → module map, docs/17 "later crates" note. | docs match tree |

Later (post-C9, unscheduled): `AttributeProxy`, `Group`, the rest of the
Database vocabulary (promote `db.rs` → tango-db), attribute/command history,
telemetry.

## Risks

- **`zeromq` crate maturity** — mitigated by the sans-io wire core; only
  `consumer.rs` changes if we fall back to libzmq bindings (`tmq`).
- **ZMQ socket thread-affinity** — libzmq sockets are not thread-safe; the
  sole-actor-ownership rule (§ consumer actor) is what makes the fallback
  safe. Any change that shares a socket outside its actor task is a bug
  regardless of which ZMQ crate is in use.
- **Shared HWM on the single event socket** — one flooding server can
  pressure delivery for all subscriptions (cppTango accepts the same).
  Mitigations, none needing API change: generous socket HWM, and the
  decode-once/fan-out actor can be sharded per server internally later.
- **broadcast requires `Clone`** — satisfied by `Arc<EventData>`; never
  derive Clone on the decoded payloads themselves to "fix" a compile error.
- **Actor leaks** — every spawned task must be owned by a handle whose drop
  (or `Weak` upgrade failure in the registry) ends the task; no detached
  spawns.
- **Registry vs. tests** — hidden state is per-endpoint, which isolates
  tests naturally; revisit (explicit context, docs/17-style decision) only
  if a real collision appears.
- **tokio + MSRV** — tokio 1.x supports rust 1.75 today; pin workspace
  `tokio` version in `workspace.dependencies` and note the MSRV coupling.
