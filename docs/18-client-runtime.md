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
`Arc<EventPayload>` into subscription buffers (§5). Heartbeat loss is
emitted as an error-flagged event (`DevError { reason: "API_EventTimeout"
}`) into the same buffers — consumers learn about staleness the same way
cppTango callbacks do (C8). Automatic resubscribe on heartbeat loss is now
built, but scoped to `subscribe_event_stateless` only (C8 item 3, closed
out): `tango-client`'s `run_stateless_supervisor` watches its own forwarded
events for this same `API_EventTimeout` reason and, on seeing it, re-runs
the whole `ZmqEventSubscriptionChange` handshake — the same retry loop it
already uses for "not reachable yet" on first connect, per this section's
original "ride the same heartbeat machinery" plan. Plain `subscribe_event`
streams still only *report* heartbeat loss, unchanged — cppTango's
`KeepAliveThread` resubscribes every subscription process-wide; here that
behavior is opt-in per stream (use `subscribe_event_stateless` for it)
rather than silently changing what a fixed `subscribe_event` subscription
does underneath a caller holding its `SubscriptionId`.

### 3. Subscription flow (tango-client/src/events.rs)

`subscribe_event` = admin `ZmqEventSubscriptionChange` (`command_inout`
returning the `DevVarLongStringArray` of endpoints + topic — wire already
proven from the BEAM, docs/04) → lookup-or-spawn the process consumer →
`connect` its sockets to any new endpoints + register the topic (refcount,
`SUBSCRIBE` filter on first ref) → return the stream, whose `SubscriptionId`
is also on every event it yields (`stream.id()`, `ev.id`). Dropping the
stream unsubscribes via a guard (last ref clears the ZMQ filter). Where
cppTango returns a bare `int event_id` for both unsubscribe and queue
lookup, ownership covers unsubscribe and the `SubscriptionId` covers
lookup.

**Not yet built**: a synchronous read-and-push of the attribute's current
value as the subscription's first event (cppTango does this so a caller
sees a value immediately rather than waiting for the next push/poll cycle).
The other gap this note originally tracked — client-side keep-alives, when
liveness was purely passive — closed in C12:
`DeviceProxy::confirm_event_subscription` re-runs the
`ZmqEventSubscriptionChange` "subscribe" handshake for an existing
subscription (a Tango server expires subscriptions never re-confirmed,
~600s), and returns the rendezvous so a caller can also detect a server
restart by the answer changing. Calling it on a schedule is the caller's
job — `tango-pump`'s manager does (docs/19); bare `subscribe_event`
streams still do not, so a plain stream held past the server timeout goes
quiet until its heartbeat-loss error fires.

`subscribe_event_stateless` (cppTango's `subscribe_event(..., stateless:
true)`, C8 item 3, closed out) returns an `EventStream` immediately even if
the device/admin/attribute isn't reachable yet: a background task
(`run_stateless_supervisor`) retries the rendezvous-then-actor-subscribe
sequence every `RESUBSCRIBE_RETRY_INTERVAL` (5s) until it succeeds, and every
gap — the initial one or a later heartbeat-loss disconnect, §2 — delivers a
synthetic `Errors` event (reason `API_EventTimeout`, the same one heartbeat
loss uses) so a draining caller can tell "not currently receiving events"
from "no events yet". Its `SubscriptionId` is minted up front
(`tango_zmq_events::consumer::detached_subscription_id`, backed by its own
slotmap, decoupled from any actor) rather than being the actor's own
subscription id, since that one is torn down and rebuilt across retries —
the public id stays constant for the stream's whole lifetime regardless.
Live-proven in `tests/live_events.rs`: subscribing to an unpolled attribute
(periodic events fault `API_AttributePollingNotStarted`-equivalent) yields
the pending error, then polling the attribute lets the same stream recover
and deliver a real event on the next retry, with `stream.id()` unchanged
throughout.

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
s.drain()             // "pull mode": non-blocking → Drained { events: Vec<Event>, missed: u64 }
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
a cloned bounded mpsc sender handed to the single process-wide consumer
actor by every subscription that feeds this sink — multi-producer /
single-consumer, no mutex in the hot path. The event's `device`/`attr_name`
are set once at `subscribe_event_into` time (not parsed back out of the
topic string or `ZmqCallInfo` per event — that would be redundant work on
every delivery for a value known once, up front) and carried as `Arc<str>`
through the actor so fan-out to the sink is a refcount bump, not a `String`
allocation, per subscribed attribute:

```rust
let mut sink = EventSink::with_capacity(65_536);
let mut slots: SlotMap<SubscriptionId, AttrState> = SlotMap::new();
for attr in &attrs {
    let id = proxy.subscribe_event_into(attr, EventType::Change, &mut sink).await?;
    slots.insert_with_key(id, AttrState::new(attr));
}
for ev in sink.drain().events {
    slots[ev.id].update(&ev);   // O(1) by SubscriptionId; ev.device/ev.attr_name
}                               // are still there for logging, no parsing needed
```

`EventSink` also implements `futures_core::Stream` (alongside `next()`/
`drain()`/`for_each_drained()`) since its underlying `mpsc::Receiver`
exposes a public `poll_recv` — free composability with `select!`/
`StreamExt::merge` for callers who already depend on a `StreamExt`-providing
crate. `EventStream` does not get the same impl: it's backed by
`broadcast::Receiver`, which has no public poll-based access, so a `Stream`
impl there would need an extra `tokio-stream` dependency and a *consuming*
adapter that gives up `next`/`drain`/`len` — a real trade-off, not a free
addition, so it stays bespoke `next()`/`drain()` only.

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
| C8 | `EventSink` + large-array proof: N attributes → one sink, scan-loop drain, heartbeat-loss surfaced as error event. Also folds in three cppTango `DeviceProxy` event-ergonomics features evaluated against this crate's design: (1) stamp `device`/`attr_name` on every `Event` uniformly, including `Errors`/`DataReady`/`InterfaceChange`/`Pipe` — today only the payload-carrying variants have a name at all, so an error event can't be traced to its attribute without a caller-side `SubscriptionId` side-table (cppTango's own `EventData` carries both on every event, error or not); (2) a synchronous `for_each_drained`/callback-shaped sugar over `drain()`, mirroring cppTango's `get_events(id, CallBack*)` — invoke-per-buffered-event in the caller's own thread, no spawned task, unlike the threaded `CallBack::push_event` docs/18 decision 4 already declined to port; (3) stateless subscription (cppTango's `subscribe_event(..., stateless: true)`, `subscribe_event_stateless`) — succeed immediately even if the device/attribute isn't reachable yet, retry in the background (`run_stateless_supervisor`), deliver a synthetic `API_EventTimeout` error event meanwhile, and reuse the exact same retry loop for resubscribe-after-heartbeat-loss rather than building the machinery twice; its `SubscriptionId` is minted up front (`detached_subscription_id`) so it stays stable across however many times the underlying wire subscription is torn down and rebuilt. `parse_rendezvous` had been silently dropping the reply's `channel_name` (the heartbeat topic) since C7 — its own SUB filter was never set, so the heartbeat socket received nothing at all until this task wired it up refcounted alongside event topics. (1)/(2)/(3) all done for `EventStream`; (1)/(2) done for `EventSink` ((3) is `subscribe_event`'s shape, not the merged-sink one). | ✅ live `EventSink` proof: 3 TangoTest attributes → one sink, one scan-loop `drain()` (`tests/live_events.rs`); heartbeat-loss-as-error-event covered by a paused-clock unit test (`tango-zmq-events::consumer`, real time would need an actual outage); stateless subscription live-proven end to end: unpolled `float_scalar` → synthetic pending error → polled → real event on the next retry, `stream.id()` unchanged throughout (`tests/live_events.rs`) |
| C9 | Docs sync: docs/15 gap table (events/client rows), docs/16 §A → module map, docs/17 "later crates" note. | ✅ docs match tree |

Later (post-C9, unscheduled): `AttributeProxy`, the rest of the Database
vocabulary (promote `db.rs` → tango-db), attribute/command history,
telemetry.

| # | Task | Exit criterion |
|---|---|---|
| C10 | `Group` (`tango-client/src/group.rs`): the tree (add/remove/contains/get_device/get_group/enable/disable), the `*`-wildcard matcher, and `ping`/`command_inout`/`read_attribute`/`write_attribute` fan-out via one flat `join_all` over a flattened leaf list. Deliberately deferred: the positional per-device-`Vec<T>`-argument fan-out (cppTango's `command_inout(name, Vec<DeviceData>)`/`write_attribute(name, Vec<T>)`, matching values to devices by `get_device_list` order — the smallest, most niche of the six original gaps) and the `*_asynch`/`*_reply` calling convention (collapses into the plain `async fn`s the same way decision 4 already collapsed it for `DeviceProxy`). | ✅ 14 unit tests (tree shape incl. the Group.h doc's own nested-hierarchy example, wildcard matching, mocked fan-out incl. per-device failure/skip isolation) + live `group_fans_out_against_a_live_device` (`tests/live_ops.rs`): both `add` forms (exact name, `*`-wildcard via `find_devices`) resolve `sys/tg_test/1`, then `ping`/`command_inout(DevLong)`/`read_attribute(double_scalar)` all fan out and decode correctly |
| C11 | `tango-webview` demo webapp (axum; discovery/read/write/poll/commands/props/locking/Group + both event modes over SSE) and the fixes it shook out of tango-client live: 3s `CONNECT_TIMEOUT`, dead-actor registry heal (`is_alive`), wildcard `Group::add` skip-and-report, `next_batch(max_rows, max_age)` on `EventStream`/`EventSink`. | ✅ browsed/driven live against the local Database + TangoTest |
| C12 | High-rate ingest (docs/19): `tango-pump` crate (one pump task fanning batches to `BatchOutput` writer tasks / live + conflated broadcasts / `LastValues` query cache; one manager task owning bulk subscribe, retry, heartbeat-loss rebuild, keep-alive) over new tango-client seams — `SinkHandle` (subscribe concurrently while draining), per-id `unsubscribe`, `confirm_event_subscription` (closes axis 3 §3's keep-alive gap; reply doubles as restart detector), `set_attribute_config` full version ladder (wire op names are `set_attribute_config*`, not cppTango's internal `set_attr_config` — found live via `BAD_OPERATION`). | ✅ live end-to-end proof (`tango-pump/tests/live_pump.rs`): exact events==rows reconciliation on shutdown, zero ingest drops, keep-alive live; flood bench (`tango-zmq-events/examples/flood_bench.rs`): ~646k ev/s scalar sustained through the consumer actor, ~126k ev/s at 2.2 KB frames, zero sink drops (docs/19 for the numbers and the zeromq PUB findings) |

## `Group` — cppTango reflection and gap analysis (post-C9)

Read straight from cppTango's actual `Group`/`GroupElement`/`GroupReply*`
sources (`src/client/{Group,GroupElement,GroupInternal,GroupDeviceElement,
Group*Reply*}.cpp`), not just the docs/16 §A one-liner, to scope the module
before it's built.

### What cppTango's `Group` actually is

- **A tree, not a flat set.** `Group` and `DeviceProxy` both derive from a
  common `GroupElement` (`is_group_i()`/`is_device_i()`); a `Group` owns a
  `GroupElements` vector of children that can themselves be groups
  (`GroupInternal::add(Group*, tmo_ms)`) or devices
  (`add(pattern, tmo_ms)`/`add(patterns, tmo_ms)`, resolved via a **Database
  wildcard query**, not a client-side filter). Every op (`ping`, `command_inout`,
  `read_attribute`, …) has an `fwd` flag that recurses into child groups by
  default — `get_size(fwd)`, `get_device_list(fwd)`, `contains(pattern, fwd)`
  all walk the tree. Our design has no tree/hierarchy concept at all today —
  `DeviceProxy` values only, no notion of a named sub-group or an `fwd` walk.
- **Per-element enable/disable, not just membership.** `GroupElement::enable`/
  `disable`/`is_enabled()` exclude an element from group-wide ops without
  removing it from the hierarchy (`Group::enable(device_name, fwd)`); every
  reply also carries `group_element_enabled()` so a caller can tell "excluded"
  from "executed and failed". No equivalent state in our design.
- **Name-pattern addressing throughout**, not just at `add()`-time:
  `remove(pattern, fwd)`, `contains(pattern, fwd)`, `enable`/`disable`,
  `get_group(name)` (dotted fully-qualified names to disambiguate same-named
  subgroups, e.g. `gauges.cell-02.penning`) all match against the same
  tokenizer/wildcard matcher `GroupElement` implements privately
  (`tokenize_i`/`match_i`, `*` wildcards). `Group::add(pattern)` uses the
  identical database-driven name resolution `DeviceProxy::new` already does
  (`DbGetDeviceExportedList`-shaped query) — no new wire op, but `db.rs` does
  not yet expose a **wildcard device list** query (only lookup-by-exact-name
  via `DbImportDevice`); that's a real gap, not just an ergonomics one.
- **Fan-out is the existing async convention, doubled.** Internally, every
  "synchronous" `Group` method (`command_inout`, `read_attribute(s)`,
  `write_attribute(s)`) is implemented as its own `_asynch_i` fan-out over
  each child's `DeviceProxy::command_inout_asynch`/`read_attribute_asynch`/
  `write_attribute_asynch`, immediately followed by a blocking gather
  (`*_reply_i`) — i.e. cppTango's `Group` sync API *is* its async API run
  eagerly to completion. This is exactly `join_all` over per-device
  `DeviceProxy::command_inout`/`read_attribute(s)`/`write_attribute(s)` calls
  in an async-native client (docs/17 §A note, docs/18 decision 4) — no new
  calling convention needed, confirming the crate boundary call already made.
  The public async variants (`command_inout_asynch`/`*_reply`,
  `read_attribute_asynch`/`*_reply`, …) collapse away the same way plain
  `DeviceProxy` async calls did — a plain `async fn` returning the aggregated
  reply list *is* both cppTango APIs at once.
- **Per-device argument fan-out.** The `std::vector<DeviceData>`/
  `std::vector<T>` overloads of `command_inout`/`write_attribute` send a
  *different* value to each device, positionally matched to `get_device_list(fwd)`
  order (throws if the vector length doesn't equal group size). This is a real
  API shape to replicate, not just sugar — `Vec<T>` zipped against the
  device list, length-checked up front.
- **Reply shape is per-element, error-carrying, not error-propagating.**
  `GroupReply`/`GroupCmdReply`/`GroupAttrReply` bundle `dev_name()`,
  `obj_name()` (command/attribute name), `has_failed()`, `group_element_enabled()`,
  and `get_err_stack()` (a `DevErrorList`) **per device**, with a *process-wide*
  static toggle (`GroupReply::enable_exception(bool)`) switching between
  "return the list, caller checks `has_failed()`" and "throw on first failure."
  One failed device never aborts the batch; the reply list is always the same
  length as the group. In Rust terms this is `Vec<Result<T, DevFailed>>` (or a
  small `GroupReply<T>` struct carrying `dev_name`/`obj_name`/enabled-flag
  alongside the `Result`) from a `join_all` that never short-circuits — no
  `?`-propagation, no global exception-mode static (that's a cppTango-ism we
  don't need to port; ergonomics-over-parity, per the standing feedback memory).

### Concrete gaps against our current tango-client (as of C10 — five of six closed)

1. **~~No hierarchy/tree type~~ — CLOSED (C10, `group.rs`).** `Group` holds a
   `Vec<Member>` where `Member::Device`/`Member::Group` is a plain enum, not
   an inheritance hierarchy over cppTango's `GroupElement` base — Rust's sum
   type says "exactly one of two kinds" natively, no `is_device_i()`
   runtime tag needed. `add`/`remove`/`get_group`/`get_device`/`contains`/
   `get_device_list` all walk it, `fwd`-gated exactly as cppTango does;
   `get_group` additionally resolves dotted fully-qualified names
   (`"gauges.cell-02.penning"`) via a prefix threaded through the recursion
   rather than a stored parent pointer (cppTango's own mechanism, which we
   have no `Weak`/back-reference need for). No mutex around the element
   `Vec` (cppTango's `TANGO_GROUP_HAS_THREAD_SAFE_IMPL` exists only because
   C++ raw pointers need one); attaching a group to its own descendant — a
   cycle cppTango checks for at runtime — is impossible to construct at all
   in Rust, since moving a `Group` into `self.members` cannot also leave it
   reachable from inside itself.
2. **~~No wildcard device-list query in `db.rs`~~ — CLOSED (pre-C10).**
   Traced cppTango's own resolution path
   (`GroupElementFactory::resolve_device_names` →
   `Database::get_device_defined` → `DbGetDeviceWideList`, confirmed straight
   from `Database.cpp`) and added `Database::find_devices(filter) ->
   Vec<String>` (`db.rs`): a bare `DevString` argin, `DevVarStringArray`
   argout. Live-proven (`find_devices_matches_a_live_device_by_wildcard`,
   `tests/live_ops.rs`) and now exercised end-to-end by `Group::add`'s own
   `*`-wildcard path.
3. **~~No enable/disable/per-element-state concept~~ — CLOSED (C10).** Both
   `Member` variants carry their own `enabled: bool`; `enable`/`disable`
   flip the first depth-first match (device *or* whole sub-group — cppTango
   allows disabling an entire branch as one unit, and so does this).
   `is_enabled` reports `false` for a name that doesn't exist at all,
   matching cppTango's `ge != nullptr ? ge->is_enabled() : false` exactly.
4. **~~No aggregate reply type~~ — CLOSED (C10).** [`GroupReply<T>`]
   (docs/18's `group.rs`) is `{ device: String, result:
   Option<Result<T, InvokeError>> }` — `None` for "skipped, disabled",
   replacing cppTango's three near-identical reply classes plus the
   process-wide `enable_exception` static that decided whether a failure
   throws or must be checked. Every fan-out op (`ping`/`command_inout`/
   `read_attribute`/`write_attribute`) flattens the tree into leaves first
   (a plain synchronous walk — no recursive `async fn`, which would need
   boxing), then one flat `join_all` over that list, so depth-of-nesting
   never changes how the I/O is issued the way cppTango's recursive
   per-subgroup asynch dispatch (and its `arp` request-id gather table) does.
5. **~~Name pattern matching/tokenization~~ — CLOSED (C10).** cppTango's
   `*`-wildcard matcher (`tokenize_i`/`match_i`) ported faithfully (same
   *behavior*, since this is user-facing matching semantics, not an internal
   shape free to diverge) but far shorter in Rust: split the pattern on `*`,
   require each fragment to appear in order as a case-insensitive substring
   — `str::split`/`str::find` replace cppTango's hand-rolled tokenizer loop.
6. **Positional per-device argument fan-out** for the `Vec<DeviceData>`/
   `Vec<T>` `command_inout`/`write_attribute` overloads — **deliberately
   deferred**, not closed. The smallest and most niche of the six (cppTango's
   own docs call it needing "a priori perfect knowledge of device order");
   left as a follow-up rather than built speculatively.

None of this needed new wire types or a new crate — it is entirely the
`tango-client` module docs/17 already reserved (`group.rs`), built on the
existing async op matrix + `db.rs`. `Group`/`GroupReply`/`GroupError` are now
part of `tango-client`'s public API (`lib.rs`); 14 unit tests plus one live
proof (`tests/live_ops.rs`) exercise the tree shape (including the Group.h
doc's own nested-hierarchy example), wildcard matching, and mocked/live
fan-out (including per-device failure and disabled-skip isolation).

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
