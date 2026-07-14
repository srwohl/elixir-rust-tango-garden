# A GraphQL dashboard API over tango-webview — why, and what it looks like

Companion to docs/19 (`tango-pump`), which already named this as a "not
built yet" leg: *"GraphQL demo — `async-graphql` subscriptions over
`conflated_feed()`, queries over `LastValues`. The legs exist... the GraphQL
demo doesn't."* This doc is the design that leg should follow, reached by
working through — and rejecting — two other shapes first. Nothing here is
built or live-verified yet; treat every claim about existing code as
grounded in a direct read of `tango-webview`/`tango-pump` source on
2026-07-05, and every claim about new code as a proposal, not a finding.

## Why this doc exists: two rejected alternatives first

The question that started this wasn't "should we add GraphQL" — it was
"do we need to run Redis alongside Tango, or can Tango be its own cache?"
Two shapes were considered and rejected before landing on the one below;
recording why matters as much as the schema itself, since both rejections
turned on the same test: **does this solve a real problem, or does it just
sound complete?**

1. **A hand-rolled Redis clone (GET/PUT + Streams) inside `tango-webview`.**
   Rejected once traced to its actual value proposition: Redis's real job
   here would be durability across restarts, and Tango already owns that —
   `AppState`'s in-memory cache is fine for "live," and durable history is
   HDB++/a Timescale sink's job (docs/19's own "Real DB output" gap), not a
   second archive we'd be inventing badly. Wire-compatible RESP would have
   bought real-client-library ergonomics, but only if some consumer other
   than our own frontend needed to speak actual `redis-py`/`ioredis` — no
   such consumer was identified.
2. **A bespoke "view spec + live diff" protocol** (client declares a
   device/attribute selection once, server resolves an initial snapshot —
   live cache plus historical backfill — then pushes diffs for exactly that
   shape, LiveView-style). This was the *right instinct* — it correctly
   separates "what shape does the client want" from "how do we keep it
   live" — but it fails the goal that emerged once the actual audience was
   named: **"I want people to be able to make dashboards and UIs from it."**
   That goal makes the client SDK the real deliverable, not the wire
   protocol, and a bespoke protocol means *we* write and maintain that SDK,
   for every frontend framework, forever, plus the discovery docs a schema
   would give for free.

GraphQL wins specifically against goal 2, not against goal 1 — it does
nothing Redis-shaped at all. Its actual value here is the client ecosystem
(Apollo/urql/Relay per framework, `graphql-ws` for subscriptions,
introspection as self-documenting discovery, GraphiQL as a free exploration
tool) and nothing about its query-execution model is worth adopting for its
own sake. So the design below keeps the bespoke idea's internals — resolvers
wired directly to the same live cache and event fan-out already built —
and only adopts GraphQL as the outer contract.

## What already exists — no new wire work

`tango-pump`'s `LastValues` cache (`tango-pump/src/cache.rs:26`) is
doc-commented, unprompted by this design, as *"the query leg (GraphQL/REST
'current value' reads, no device traffic)"* — this was anticipated by
docs/19, not invented here:

- **`AppState`** (`tango-webview/src/state.rs:74`) already holds the pump,
  the device tree, and the `Database` handle a `Query.tree`/`Query.device`
  resolver would read from directly — `AppState::tree()` and
  `AppState::device()` are already exactly the right shape.
- **`pump.last_values().get(device, attr)`** (`tango-pump/src/cache.rs:32`)
  is already the zero-device-traffic read `AttributeInfo.current` needs.
- **`pump.live_feed()`** (used today by `EventHub` in
  `tango-webview/src/events.rs:81`) is the event source a `Subscription`
  resolver would filter, the same way the existing WS bridge task does.
- **`api.rs`'s existing REST handlers** (`attr_write`, `run_command`,
  `device_detail`, `tree`) are line-for-line what `Mutation`/`Query`
  resolvers would wrap — this is a second contract over the same calls,
  not new business logic.

One thing checked and found **not** already wired: `AppState::new()`
(`state.rs:126`) deliberately does not call `.conflated_tap(...)` on the
`PumpBuilder`, with an explicit comment that building that tap costs real
CPU (a per-batch `HashSet` + an extra `Arc<Event>` clone+send) for every
consumer that opts into `.last_values()`, "regardless of whether any
receiver is ever subscribed." Adding a GraphQL subscription leg over
`conflated_feed()` (docs/19's suggested source, since a dashboard wants
latest-value-per-attribute, not the full per-event log `live_feed()`
serves) means this cost stops being hypothetical — turning on
`.conflated_tap(N)` is real, first task-ladder work, not a config flip
with no consequence.

## Second consumer, confirmed: Grafana

The GraphQL-vs-hand-rolled-protocol question got reopened in discussion
after this doc was first drafted, on a fair challenge: if we're building
our own ergonomic TypeScript client on top anyway (see "TS client" below),
does GraphQL's headline benefit — free client libraries per framework —
ever actually reach anyone, or does it just sit underneath our own facade
unused?

It reaches someone: **Grafana**, named as a second, real consumer, wanted
specifically because people already like building dashboards in it.
Grafana has existing community datasources (e.g. the Infinity datasource)
that speak GraphQL out of the box — point one at `/api/graphql`, write a
query, done. A hand-rolled wire protocol would have bought nothing for
that consumer; Grafana can't speak a bespoke format without us writing and
maintaining a real Grafana backend plugin (Go plugin + query editor), a
larger and more specialized commitment than the wire-protocol design work
it would have replaced. That's the same "who else actually reads this"
test the two rejected alternatives above were held to, and this time
GraphQL passes it on its own merits, not hypothetically.

Practical consequence: Grafana panels are refresh-interval polling
consumers, not push subscribers, almost universally. `Query.device` /
`Query.devices` / the new `attributesAcross` (below) on a refresh timer is
the whole Grafana story — `Subscription.attributeEvents` is not needed for
Grafana and stays scoped to our own TypeScript client, where true push
matters.

## TS client: a facade, not a new protocol

Given the above, our TypeScript client is **not** a second wire protocol —
it's an opinionated layer on top of an ordinary GraphQL client
(`graphql-request` or `urql` for queries/mutations, `graphql-ws` for
subscriptions), which is where GraphQL's actual client-library payoff for
*us* lands. What it adds, and what a raw GraphQL client does not give you:

- **`form([{device, attr}, ...])`** — a heterogeneous, hand-declared set of
  bindings for a control panel. One batched query for initial values, one
  batched `attributeEvents(devices, attrs)` subscription for the whole set.
- **`group(devices, attr)`** — the homogeneous case, e.g. ten motors'
  `Position` for a table/grid widget. Expands to the same keyed bindings as
  `form`, with collection ergonomics (indexed by device name, sortable by
  quality) instead of making the caller enumerate keys. Backed by the new
  `attributesAcross` query below rather than the heavier `devices { ... }`
  object graph, so a group widget doesn't pull full `Device` objects just
  to read one attribute per device.
- **A per-key reactive store**, not a whole-form re-render on every event —
  each incoming `AttributeValue` patches exactly the `device.attr` key it
  belongs to (an atom/signal per key), so a component bound to one field
  doesn't re-render when a sibling field in the same form changes. Neither
  Apollo nor urql gives you this for subscriptions out of the box; it's the
  one piece of real client-side work this design requires.
- **Tango vocabulary, not generic form-library vocabulary** — a bound field
  is a handle shaped like `AttrValue` (`.value`, `.quality`, `.timestamp`,
  `.write()`), and validation constraints (writable, dataType, format) are
  derived from `AttributeInfo`/`AttributeConfig`, not hand-authored per
  form.

The id-based multiplexing this implies (one form/group id standing in for
many `device.attr` keys) lives entirely in this client-side layer, mapped
onto ordinary GraphQL variables and subscription arguments — it is not a
new server-side wire format, and Grafana and any other direct GraphQL
consumer never see it.

## Schema

```graphql
type Query {
  tree: Tree!                          # AppState::tree()
  device(name: String!): Device
  devices(domain: String, family: String): [Device!]!

  # Lean batch read for the "one attribute, many devices" widget shape
  # (a group of ten motors' Position, say) — avoids pulling a full Device
  # object graph (state/status/all attributes/commands) per device just to
  # read one field. pump.last_values(), zero device traffic, same as
  # AttributeInfo.current below.
  attributesAcross(devices: [String!]!, attr: String!): [AttributeValue!]!
}

type Tree {
  domains: [String!]!
  offline: [OfflineDevice!]!
}

type OfflineDevice { name: String!, error: String! }

type Device {
  name: String!
  state: String                        # DeviceProxy::state() today — see
                                        # "maximum surface through the pump"
                                        # below, this should become a
                                        # pump.last_values() read instead
  status: String
  attributes: [AttributeInfo!]!        # DeviceProxy::all_attribute_config()
  commands: [CommandInfo!]!
  locked: Boolean!
}

type AttributeInfo {
  name: String!
  dataType: String!
  dataFormat: String!
  writable: Boolean!
  current: AttributeValue              # pump.last_values(), zero device traffic
  history(from: DateTime!, to: DateTime!): [AttributeValue!]!   # gap — see below
}

type AttributeValue {
  value: JSON!
  quality: String!
  timestamp: DateTime!
}

type Mutation {
  writeAttribute(device: String!, attr: String!, value: JSON!): AttributeValue!
  runCommand(device: String!, cmd: String!, arg: JSON): JSON!
}

type Subscription {
  # server-push diffs, filtered server-side over conflated_feed() —
  # not a client-side re-query of the whole schema per event
  attributeEvents(devices: [String!], attrs: [String!]): AttributeValue!
}
```

## Design principle: maximum surface through the pump

The rule this schema should hold itself to: **any resolver that isn't
deliberately forcing a fresh device round trip reads `pump.last_values()`
(`.get()` for one key, `.all()` for "whole screen at once"), never
`DeviceProxy` directly.** `Mutation.writeAttribute`/`runCommand` are the
only fields with a legitimate reason to touch a device live — writes and
command execution are the entire point. Every read-side field should be
answerable from the pump's cache alone.

Checked against that rule, one field in the schema above doesn't hold up
yet: `Device.state`/`Device.status` are documented as `DeviceProxy::state()`
calls, i.e. live device traffic on every `Query.device`/`devices` read —
the same cost-per-query the `current` field deliberately avoids. Tango's
`State` is an ordinary eventable pseudo-attribute (Change events like any
other), so the fix is for the pump's default subscription set to include
`State` per device alongside whatever attributes are configured, landing
it in `LastValues` the same way. `Status` is a plain string and its
eventability isn't verified here — if it doesn't push Change events the
way `State` does, it may have to stay a live (or periodically-polled,
cached-with-TTL) read; call this an open question for whoever picks up the
task-ladder item below, not a settled fact.

| Field | Backed by | Status |
|---|---|---|
| `Query.tree`/`device`/`devices` | `AppState::tree()`, `AppState::device()` | exists |
| `AttributeInfo.current` | `pump.last_values().get(device, attr)` | exists — the field `LastValues`'s own doc comment was written for |
| `Query.attributesAcross` | `pump.last_values().get(device, attr)` per device in the list | **does not exist** — thin resolver over an already-existing cache read |
| `Device.state`/`status` | `DeviceProxy::state()`/`status()`, live | exists, but violates the pump-maximization rule above — should move to `pump.last_values().get(device, "State")` once the pump subscribes to `State` by default (`status` TBD, see above) |
| `Mutation.*` | existing `DeviceProxy` calls already used in `api.rs`'s `attr_write`/`run_command` | exists |
| `Subscription.attributeEvents` | `pump.conflated_feed()`, filtered by device/attr in the resolver | primitive exists; tap not enabled (see above) |
| `AttributeInfo.history` | a time-range read against Timescale | **does not exist** — no Timescale `BatchOutput` writer or reader has been built (docs/19, "Real DB output" gap); `BatchOutput` is a trait with that use case named only in a doc comment |

## Recognized gap: `history`

`AttributeInfo.history` is aspirational until a Timescale `BatchOutput`
writer and a corresponding read path exist. Two honest options for v1,
choose one rather than shipping a silent empty list:

- Omit the field entirely from the first schema, add it once the Timescale
  leg lands.
- Ship the field but resolve it to an explicit typed GraphQL error
  (`"history not yet available"`) so a dashboard author's UI can
  distinguish "no data in range" from "this capability doesn't exist yet."

## Where this lives

Inside `tango-webview`, not a new crate: a new `src/schema.rs` module,
`async-graphql` + `async-graphql-axum` added to `Cargo.toml` (no such
dependency exists there today), mounted at `/api/graphql` in `api.rs`'s
existing `Router` — **alongside**, not replacing, the current REST routes
and the binary WebSocket. The binary WS stays the high-throughput firehose
path for `tango-webview`'s own event-log UI (its whole reason for existing,
per `events.rs`'s framing doc comment, is to avoid `serde_json::Value` and
decimal text on a hot path); GraphQL becomes the ergonomic, schema-discoverable
surface for third-party dashboards, which don't need every intermediate
event, just latest values and diffs.

## Task ladder (sequencing sketch — not started)

| # | Task | Exit criterion |
|---|---|---|
| G0 | Add `async-graphql`/`async-graphql-axum` deps; `schema.rs` with `Query` only (`tree`/`device`/`devices`, `AttributeInfo.current` from `last_values()`), mounted at `/api/graphql`. | GraphiQL playground loads; a query for a known TangoTest attribute's `current` value matches `GET /api/pump/last_values`. |
| G1 | `Mutation` (`writeAttribute`/`runCommand`), thin wraps of `api.rs`'s existing handlers. | a GraphQL mutation write round-trips against a real TangoTest attribute, read back via `current`. |
| G2 | Enable `.conflated_tap(N)` in `AppState::new()`; `Subscription.attributeEvents` filtering `conflated_feed()` by device/attr. | a `graphql-ws` client subscribed to one attribute receives a live update when the value changes on a real device, and does *not* receive updates for other attributes it didn't ask for. |
| G3 | Decide and implement the `history` disposition above (omit vs. typed error) — real Timescale-backed resolution is its own follow-up task, gated on docs/19's "Real DB output" leg landing first. | schema either has no `history` field, or every call to it returns the agreed explicit error, proven by a test. |
| G4 | A minimal example dashboard (one framework, e.g. React + urql) consuming `Query`/`Subscription` against a live TangoTest instance, as the actual proof of the "people can build dashboards" goal. | a live browser page shows a TangoTest attribute's value and updates in real time with no hand-written WebSocket parsing code. |
| G5 | `Query.attributesAcross(devices, attr)`, a thin resolver over `pump.last_values().get()` per device — no new caching, no `DeviceProxy` calls. | a query for one attribute across N TangoTest-like devices returns N values in one round trip, response shape has no per-device `Device` wrapper. |
| G6 | Move `Device.state` onto `pump.last_values().get(device, "State")`; add `State` to the pump's default per-device subscription set if not already implicit. Decide and document the `status` disposition (pump-backed if eventable, else explicitly live/cached-with-TTL). | `Query.device(name).state` returns a value with zero device traffic, verified the same way `AttributeInfo.current` was — no live `DeviceProxy::state()` call on the query path. |
| G7 | TS client package skeleton: `form()`/`group()` constructors over `graphql-request`/`urql` + `graphql-ws`, per-key reactive store (one atom/signal per `device.attr`), Tango-shaped field handles (`.value`/`.quality`/`.timestamp`/`.write()`). | a form spanning 3+ keys issues exactly one query and one subscription regardless of key count; updating one key's component does not re-render a sibling field's component. |

## Risks

- **`conflated_feed()` has a real, previously-avoided cost.** `state.rs`'s
  own comment is explicit that this tap costs CPU unconditionally once
  built, independent of subscriber count — G2 is not a free flag flip,
  budget for it.
- **Naive GraphQL subscription implementations re-run the whole query per
  event.** The design above deliberately avoids this (resolver reads
  directly off `conflated_feed()`, filtered, not a full requery-and-diff),
  but this must be verified against however `async-graphql`'s subscription
  executor actually behaves before G2 is called done — it's an assumption
  about the crate, not yet checked against its source.
- **`history` is the one field likely to be judged the "point" of a
  dashboard API** (anyone building a chart wants a time range, not just a
  live tile) — shipping G0–G2 without a clear, honest answer for `history`
  risks the schema reading as more complete than it is. G3's explicit-error
  option exists specifically to avoid that impression.
- **`status`'s eventability is assumed, not verified.** G6 depends on
  `State` behaving as an ordinary eventable pseudo-attribute, which is a
  safe assumption across Tango devices; `status` making the same trip is
  not verified here and could turn out to need its own polling/TTL story
  instead of a clean pump-backed read.
- **The TS client (G7) staying a thin facade, not quietly becoming a
  second protocol.** The entire justification for keeping GraphQL — see
  "Second consumer, confirmed: Grafana" above — depends on the client-side
  layer being id-to-GraphQL-variables mapping and a reactive store, not a
  parallel wire format that only our own SDK speaks. If `form`/`group`
  grow their own request/response framing instead of issuing ordinary
  GraphQL operations, the Grafana-shared-schema argument quietly stops
  being true.
