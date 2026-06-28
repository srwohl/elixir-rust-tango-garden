# Findings — cppTango polling & change events (toward B3)

Research grounding for phase 08 **B3 (events off the call path)**. The trigger model
the runtime adopts — a poller per attribute that interoperates with Tango's
polling configuration — turns out to be considerably more detailed than "a timer
firing every N ms", so this captures how cppTango actually does it (from the
cppTango sources on GitLab) and how we map it onto BEAM/OTP.

Sources (cppTango `main`):
`src/server/DServer_poll.cpp`, `src/server/PollThread.cpp`,
`src/server/EventSupplier.cpp`, `src/server/ZmqEventSupplier.cpp`.

## 1. Polling configuration lives in the database

Polling is **configuration**, not code. It is stored as device properties and read
at server boot, then mutated at runtime:

| property | meaning |
|----------|---------|
| `polled_attr` | alternating `[attr_name, period_ms, attr_name, period_ms, …]` — attributes polled automatically |
| `polled_cmd` | same, for commands |
| `non_auto_polled_attr` / `non_auto_polled_cmd` | objects explicitly **excluded** from automatic startup polling |

Per-attribute **change-event thresholds** are *also* attribute properties, consumed
by the event supplier (see §3): `abs_change`, `rel_change` (and the archive-event
`archive_abs_change` / `archive_rel_change`, plus `event_period`).

At boot, `DServer::polling_configure()` reads `polled_attr` for each device and
builds a poll object per attribute with its update period `upd`.

## 2. Runtime management — the `DServer` admin commands

`DServer_poll.cpp` exposes the polling-management command surface. Argument
layouts (verbatim shape):

| command | argin | effect |
|---------|-------|--------|
| `AddObjPolling` | `DevVarLongStringArray` — `svalue=[device, "attribute"\|"command", name]`, `lvalue=[period_ms]` | start polling the object; create thread if none; validate `period ≥ MIN_POLL_PERIOD`; reject forwarded attrs / `Init` / already-polled; persist to `polled_attr` when `with_db_upd` |
| `RemObjPolling` | `DevVarStringArray [device, type, name]` | stop polling; kill thread if last object; **fire error events** to any subscribers (`API_PollObjNotFound`, "Polling has just being stopped!"); update `polled_attr` / `non_auto_polled_attr` |
| `UpdObjPollingPeriod` | `DevVarLongStringArray` (as Add) | change an existing object's period |
| `StartPolling` / `StopPolling` | none | global on/off; status → "The polling is ON/OFF" |
| `DevPollStatus` | `device` (string) | `DevVarStringArray` of multiline status per polled object: name, type, **period (ms)**, ring depth, last-poll exec time, time-since-update, recent deltas, last exception |

DB persistence goes through `dev->get_db_device()->put_property()`.

## 3. The poll loop and how events fall out of it

`PollThread.cpp`: the thread keeps a `std::list<WorkItem>` ordered by
`wake_up_date`. Each `WorkItem` holds `{dev, update, wake_up_date, name,
needed_time}`. `compute_sleep_time()` sleeps until `works.front().wake_up_date`;
on wake it polls the front item, then reschedules `wake_up_date += update` and
re-inserts in sorted order (`insert_in_list`).

Polling an attribute (`poll_attr`):
1. read via the device IDL — `read_attributes_5()` (IDL ≥ 5) into `AttributeValueList_5`;
2. store in the `PollObj` ring buffer — `insert_data(argout_5, …)`;
3. **fire events** — `event_supplier->detect_and_push_events(dev, ad, except, name, before_cmd)`
   for each supplier (notifd + ZMQ). This fires `CHANGE_EVENT`, `PERIODIC_EVENT`,
   and `ARCHIVE_EVENT` for any subscribed object whose criteria are met.

So in classic Tango **a change event is a side-effect of a poll** — the poll loop is
the event source. (Manual `push_change_event` and event-driven-without-polling are
later additions; the polling path is the baseline B3 reproduces.)

### Change detection (`EventSupplier::detect_change`)

- thresholds copied from attribute config: `attr.rel_change`, `attr.abs_change`;
- **relative**: fire if `(curr-prev)*100/prev ≤ rel_change[0] || ≥ rel_change[1]`;
- **absolute**: fire if `(curr-prev) ≤ abs_change[0] || ≥ abs_change[1]`;
- OR of the two — either band exceeded fires;
- **first event after subscribe always fires**: when `!prev_change_event.inited`
  there is no previous value, so `is_change = true` and the baseline value is sent.

## 4. Mapping onto BEAM/OTP (what B3 builds)

| cppTango | new tree |
|----------|----------|
| `polled_attr` + `abs_change`/`rel_change` properties | `Tango.Polling.Config` behind a `Tango.Polling.Source` port — `Declared` adapter now (period from the device's attribute specs / a `polled_attr`-shaped server option; thresholds optional), `Db` adapter later (read the real property). Same `polled_attr` shape ⇒ the DB source is a drop-in. |
| `PollThread` + `PollObj` ring | `Tango.Attr.Poller` — one GenServer per polled `{object_key, attr}`: `send_after` at `upd`, reads the `AttributeValue_5` by dispatching `%Tango.Op.ReadAttributes{}` at the owning device process (reusing the validated read path), keeps a small ring for status, runs `detect_change`, emits the **initial** event on start, publishes on change. |
| `EventSupplier` fan-out | `Tango.EventBus` — `Registry {keys: :duplicate}`, topic = the cppTango event-topic string `<fqdn><device>/<attr>.<event_type>`. |
| `ZmqEventSupplier` + heartbeat | `Tango.Event.ZmqBridge` — one per instance: lazily binds the two `chumak` PUB sockets, runs the heartbeat timer, subscribes the bus per active topic, PUBs the unchanged `Tango.Event` 4-/3-frame messages, owns the rendezvous endpoints + per-channel counter. |
| `DServer` poll/event cmds | `Tango.Server.Admin` gains `ZmqEventSubscriptionChange` + `AddObjPolling` / `RemObjPolling` / `UpdObjPollingPeriod` / `DevPollStatus` / `StartPolling` / `StopPolling`, driving a `Tango.Polling.Supervisor` (DynamicSupervisor of pollers) and the `ZmqBridge`. |

## 5. User callbacks, hardware latency, and cached values

The poller does not own hardware access. It owns Tango polling semantics: period,
ring/status, change detection, and event publication. The actual value still
comes from device-defined code (`read_attribute`) or from whatever worker/cache
that callback chooses to consult.

That distinction is important because real devices can be slow or awkward:
serial links, motors, cameras, vendor libraries, network PLCs, NIFs, and shared
hardware buses may block far longer than a polling period. B4 must therefore
avoid treating "poll every N ms" as "spawn unlimited hardware reads every N ms".

The intended BEAM shape is:

1. **Poll tick:** lightweight timer message owned by the per-attribute poller.
2. **Read request:** either dispatch to the device process for a normal
   `read_attribute`, or call a device-supplied cache/worker boundary.
3. **Timeout/late policy:** each read has a bounded budget. If it times out,
   the poller records a `DevFailed`/`ATTR_INVALID` sample and emits an error event
   when the state changes. If the previous read for the same polled object is
   still running, the next tick is skipped/coalesced rather than queued forever.
4. **Cache policy:** devices may intentionally return cached data. That cache can
   be updated by a separate sampler at hardware-safe cadence, while Tango polling
   consumes the latest value and reports quality/staleness.
5. **Change detect + publish:** only after a value/error sample exists does the
   normal cppTango-style change detection and event publication run.

This gives device authors three honest choices:

| choice | callback behavior | polling consequence |
|--------|-------------------|---------------------|
| direct read | `read_attribute` talks to fast hardware/state inline | simplest; poll latency is callback latency |
| isolated fresh read | `read_attribute` asks a bounded worker/`Task.Supervisor` and waits with timeout | slow hardware cannot crash the listener or grow unbounded work, but a device may still be busy for that call |
| cached read | a hardware sampler updates cache; `read_attribute` returns latest value + quality/staleness | polling cadence and hardware cadence are decoupled; ideal for slow/shared/rate-limited devices |

B4's first backpressure slice exposes this as configuration and status rather
than folklore: `read_timeout_ms`, one in-flight read per polled object,
skip/coalesce counts, timeout counts, late replies, and callback latency. A slow
camera should degrade that camera's attribute quality; it should not consume the
whole device server's polling capacity. The remaining shared event-supplier work
belongs behind a `GenStage`/`Flow` pipeline, where publish queue depth, downstream
demand, HWM drops, and rate semantics can be enforced across event-channel
consumers.

**Fidelity discipline (unchanged):** the wire bytes are still produced by the
validated `Tango.Event`/`Tango.CDR` codecs; the phase-07 ZMQ round-trip is re-run
against the new tree as the oracle, plus a real change-detection round-trip and the
polling-admin command surface.

**Staged for this pass:** the `Declared` source lands now and the `Db` source is a
stubbed adapter behind the same port (no live Tango Database needed to validate
B3); change-event thresholds default to "fire on any change" until `abs_change` /
`rel_change` are configured.
