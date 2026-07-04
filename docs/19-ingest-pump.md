# High-rate event ingest — the pump pattern (tango-pump)

Phase goal: a client-side pattern that mirrors and exceeds the
`hdbpp-ts-ingest` `PullIngestor` (cppTango: moodycamel
`BlockingConcurrentQueue` off the ZMQ event callbacks, a weighted
round-robin `get_events` scan thread, one writer thread batching
rows-or-age into TimescaleDB) — rebuilt on the docs/18 runtime, scaled to
tokio, and generalized from "one DB output" to "pump incoming events to
many outputs": databases, live view applications (SSE/WebSocket/LiveView),
and GraphQL query/subscription servers.

Crate: `rust/tango-pump`. Live proof: `tango-pump/tests/live_pump.rs`.
Ceiling probe: `tango-zmq-events/examples/flood_bench.rs`.

## What the C++ pattern reduces to here

The load-bearing insight: **the entire scan loop disappears**. PullIngestor's
visit credits, saturation weights, and `is_event_queue_empty` polling exist
only because cppTango buffers events per subscription and `get_events` is a
per-subscription pull. The docs/18 consumer actor already push-merges every
subscription's decode into one bounded `mpsc` (`EventSink`), so there is
nothing to sweep and nothing to schedule fairly — arrival order is the
schedule.

| PullIngestor.cpp | here |
|---|---|
| moodycamel MPSC queue | `EventSink` (bounded `mpsc`, actor-side `try_send` + shared `missed` counter) |
| `wait_dequeue_bulk_timed` rows/age batching | pump loop batching (same rows-or-age contract as `EventSink::next_batch`) |
| weighted round-robin `get_events` scan | *gone* — actor push-merges |
| writer thread + `flush(batch)` | one writer task per `BatchOutput`, own bounded queue |
| `retry_inactive_subscriptions` + `activate_subscriptions_concurrently` | manager task: per-device grouping, `buffer_unordered` bulk subscribe, retry forever |
| cppTango `KeepAliveThread` (free) | manager keep-alive pass over `DeviceProxy::confirm_event_subscription` |
| `configure_attribute_events` (`set_attribute_config`) | `DeviceProxy::set_attribute_config` (built for this phase) |
| terminal metrics dashboard | `PumpSnapshot` atomics (rates derived by the caller from two snapshots) |
| — (no equivalent) | conflated tap (latest-per-attribute per batch) and `LastValues` query cache |

## The pattern

```text
Tango servers ══ZMQ══▶ consumer actor (recv + CDR decode once → Arc<EventPayload>)
                             │ try_send, missed++ on full   ← the ONLY loss point
                             ▼
                    EventSink (bounded mpsc)
                             │ rows-or-age batching, cancel-safe
                             ▼
                       pump (one task) — lift once → Arc<Event>
        ┌──────────────┬──────────────────┬────────────────────┐
        ▼              ▼                  ▼                    ▼
  bounded mpsc     broadcast          broadcast           LastValues
  BatchOutput      live_feed()        conflated_feed()    (query cache —
  writer tasks     every event,       latest per attr      not a queue)
  (DB, Kafka, …)   lossy by lag       per batch
```

Rules (each one is a decision, not a style):

1. **Per-output policy, not one global queue.** A durable output gets a
   bounded channel + its own writer task; a live consumer gets `broadcast`
   where lagging skips (a UI only wants latest); a query gets the
   `LastValues` cache (zero device traffic, zero queue). One slow
   Timescale flush must never stall SSE, and vice versa.
2. **Backpressure resolves at ingest, deliberately.** The pump
   `send().await`s durable queues; a stalled output stalls the pump, the
   sink fills, and the consumer actor's `try_send` counts misses. Bounded
   memory, loss counted at exactly one place (`PumpSnapshot::sink_missed`)
   — versus PullIngestor's grow-forever queue. A no-drop archiver adds a
   disk-spill queue *inside its own `BatchOutput::flush`*, where it alone
   knows what is safe to repeat.
3. **Decode once, lift once, `Arc` everywhere.** One CDR decode in the
   actor, one canonical lift in the sink drain, one `Arc<Event>` per event
   shared by every leg; durable legs share one `Arc<Vec<Arc<Event>>>` per
   batch.
4. **Lifecycle is one manager, not N supervisors.** Where
   `subscribe_event_stateless` spawns a task per attribute (fine for a few
   streams), an ingestor with thousands of attributes gets one manager task
   owning every subscription's state: pending/live, per-device proxy cache,
   bounded-concurrency subscribe passes, heartbeat-loss rebuilds
   (unsubscribe-before-resubscribe, or the topic gets two sink targets and
   double delivery), and keep-alive.
5. **Batching is re-implemented in the pump, not delegated to
   `next_batch`, for shutdown correctness**: `next_batch` buffers events in
   a local `Vec` inside its future, so `select!`-ing it against a shutdown
   signal would drop whatever it had collected. The pump only ever parks in
   `sink.next()` (an `mpsc` recv, cancel-safe), so shutdown loses nothing:
   dispatch what's batched → final `drain()` → drop the sink (which
   unsubscribes) → writer tasks flush their queues — PullIngestor's
   shutdown-tail ordering, by construction instead of by comment.

## What this phase added beneath the pump (tango-client)

- **`SinkHandle`** — `EventSink` split into a drain half and a clonable
  subscribe half, so the manager can subscribe/unsubscribe/rebuild *while*
  the pump holds the sink `&mut` in its drain loop. Per-id
  `unsubscribe(SubscriptionId)` added (rebuild needs it; `Drop` still
  unsubscribes everything).
- **`DeviceProxy::confirm_event_subscription`** — the client half of
  cppTango's keep-alive, closing docs/18 axis 3 §3's "liveness is purely
  passive" gap: a Tango server expires event subscriptions that are never
  re-confirmed (~600s), so any long-lived subscription must re-issue the
  `ZmqEventSubscriptionChange` "subscribe" handshake periodically (pump
  default: 200s). The reply doubles as a **restart detector**: a rendezvous
  differing from the previous confirmation means the server came back
  elsewhere → rebuild, even if the heartbeat-loss event was dropped by a
  full sink during an overload. That reconcile is the safety net for the
  one in-band signal this pipeline is allowed to lose.
- **`DeviceProxy::set_attribute_config`** — the write side of attribute
  config, full `set_attribute_config`/`_3`/`_4`/`_5` version ladder
  (unit-proven per tier; note the IDL op names are `set_attribute_config*`
  — cppTango's *internal* method name `set_attr_config` is not the wire
  name, found live via `BAD_OPERATION`). This is how an ingestor cranks
  source event rates (PullIngestor's `configure_attribute_events`):
  read config → edit `event_prop` → write back, applied live.

Found live while proving it: **periodic events fire at the attribute's
`event_period` property (default 1000ms), not at the poll period** —
polling `double_scalar` at 100ms still pushed 1Hz until
`event_prop.per_event.period` was set. (First live run: 61 events in 14s
instead of ~560.)

## Live proof (tests/live_pump.rs, against real TangoTest)

4 attributes @ 100ms `event_period` + 1 nonexistent device (retry
isolation), pump batching 50 rows / 200ms, all four legs attached, 14s run,
keep-alive at 6s so two passes execute live:

- 565 events in 48 batches; live tap delivered them all; conflated tap and
  `LastValues` served every attribute.
- Exact reconciliation on shutdown: `events == durable output rows`,
  `sink_missed == 0`, `keepalive_rebuilds == 0`, bogus device failed and
  retried without delaying anything.

## Ceiling probe (flood_bench, synthetic PUB → consumer actor → sink)

`subscribe_into` takes raw endpoints/topics, so a local `PubSocket` floods
the real actor with real CDR-encoded `AttributeValue_5` frames — no Tango
server, measuring exactly the recv → topic lookup → decode-once → dispatch
hot path that sits under everything:

| topics | payload | sustained through the actor | sink drops |
|---|---|---|---|
| 100 | 1 double (~155 B/frame) | **~646,000 ev/s** | 0 |
| 1000 | 1 double | ~183,000 ev/s | 0 |
| 100 | 256 doubles (~2.2 KB/frame) | ~126,000 ev/s (~280 MB/s) | 0 |

Reading the numbers:

- The single process-wide consumer actor (docs/18 decision 6) has **an
  order of magnitude of headroom** over any realistic archiver load
  (PullIngestor-class deployments run 10²–10⁴ ev/s). Do not shard the
  actor now. If a deployment ever approaches these rates, the natural
  shard key is the server endpoint (one attribute lives on one server, so
  per-attribute ordering survives), and `ConsumerHandle` already hides the
  topology.
- The 1000-topic drop is *publisher-side bench artifact*: this `zeromq`
  crate's `PubSocket::send` scans the subscriber's filter list linearly
  per message. The consumer's own topic routing is a `HashMap` hit.

### zeromq-crate PUB findings (matter for any future Rust DeviceServer)

Found live while building the bench; the consumer/SUB path we ship is
unaffected (its recv future is driven by real wakers):

1. `PubSocket::send` never blocks: a frame the peer's write buffer can't
   take is **silently dropped** (ZMQ RFC 29 semantics) and `send` still
   returns `Ok`. An unpaced 500k-frame flood "completed" in 0.16s with
   exactly 128 frames delivered.
2. The peer write buffer is only flushed *during* `send` calls — its
   `try_send` polls the flush with a **noop waker**, so nothing re-wakes a
   pending flush later. A publisher that stops sending strands whatever is
   still buffered (the paced first cut of the bench froze at 128 delivered
   events forever). Server-side event publishing at rate on this crate
   would need either a keep-pumping send loop or the libzmq-backed swap
   docs/18's risk note already reserves.

## Runtime add/remove + tango-webview as the pump's first consumer (built)

The subscription set is not fixed at `start()`: `Pump::add(AttrSpec) ->
EntryId` / `Pump::remove(EntryId)` / `Pump::subscriptions()` (spec + a
live-vs-pending flag per entry) go through the manager's existing command
channel. An added spec is treated exactly like a builder-time one — first
connect attempted immediately, then retry/rebuild/keep-alive forever — and
`EntryId` is the stable public identity across however many times the wire
subscription is rebuilt (the `subscribe_event_stateless` id design,
manager-allocated). `add` never fails on an unreachable attribute; "not
connected yet" is a status, not an error. This is also the archiver's
config-reload story — something `PullIngestor` cannot do without a restart.

`tango-webview` now runs on the pump (its hand-rolled `EventHub`
subscription lifecycle is gone): every Sub button and every device-wide
"sink" panel is a `pump.add`, every Unsub a `pump.remove`; the SSE feed is
a bridge task over `live_feed()`; a `pump_metrics` SSE message every 2s
renders the pipeline's health strip in the browser (the webview twin of
the C++ terminal dashboard); `GET /api/pump/metrics` and
`GET /api/pump/last_values` expose the snapshot and the query leg over
HTTP. Pipeline shape is boot-time configuration via env
(`TANGO_WEBVIEW_BATCH_ROWS`/`_BATCH_AGE_MS`/`_SINK_CAPACITY`/
`_SUBSCRIBE_CONCURRENCY`/`_KEEPALIVE_S`/`_RETRY_S`) — the old per-request
sink `max_rows`/`max_age_ms` knobs are gone, the pump batches globally.
Live-verified: one click's worth of API calls subscribed all 71 TangoTest
attributes through the pump (462 events / 56 batches in ~3s, zero drops),
and teardown returned `active_subscriptions` to 0.

The webview keeps long-lived browser subscriptions alive past the server's
~600s expiry for free now — the exact silent-death bug the pre-pump
`EventHub` had.

## Not built yet / next steps

- **GraphQL demo leg** — `async-graphql` subscriptions over
  `conflated_feed()`, queries over `LastValues`. The legs exist (the
  webview's `/api/pump/last_values` is the query-resolver shape already);
  the GraphQL demo doesn't.
- **Real DB output** — a `BatchOutput` for Timescale/Postgres (the
  hdbpp-ts-ingest writer's Rust twin). The trait is one `flush` method.
- **Per-attribute drop attribution** — `missed` is one counter per sink;
  PullIngestor's per-subscription queue-pressure warnings have no
  counterpart yet.
- **Source event config in the builder** — PullIngestor's per-attribute
  `SourceEventConfig` (archive/change/periodic thresholds applied at
  subscribe time via `set_attribute_config`); the primitive exists, the
  builder knob doesn't.
- **AttrConf leg**: already expressible (`AttrSpec` with
  `EventType::AttrConf` merges config events into the same sink) — what's
  missing is a worked example routing them to a DB writer's schema handler.
