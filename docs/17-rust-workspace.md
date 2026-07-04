# Rust workspace plan — crate split, pluggable transports, IIOP, client

The plan for restructuring `rust/` from the single `tango-codec` crate into a
Cargo workspace, and for the first transport (IIOP) plus the client scaffold.
Companion to docs/15 (coverage & gaps) and docs/16 (subsystem inventory):
docs/16 catalogues *what* we must eventually implement; this doc fixes *where*
each piece lives so we never grow a mega-crate. Modelled on the layering of
`zero-objects/zero-dds` (`zerodds-cdr` ← `corba-giop` ← `corba-iiop` ←
`corba-ior`, POA/runtime in separate crates). Compiled 2026-07-03.

## Decisions (fixed)

1. **Scope of the first pass**: workspace restructure + a working IIOP
   transport crate (connect / invoke / fragmentation-aware read, proven
   against the existing GIOP fixtures and live captures). The DeviceProxy
   client crate is *scaffolded* (construction, address resolution, version
   guard) — its op matrix is the follow-up. The device-server **runtime is
   not built**; we keep only the *contract* the runtime must implement
   (the generated per-version traits + facade), in its own crate.
2. **I/O model**: sans-io protocol core. We will likely need **both a sync
   and an async runtime; the client is always async.** So framing,
   fragmentation and connection state are I/O-free state machines; a blocking
   `std::net` driver is built now; an async (tokio) driver later drives the
   *same* state machine. Core crates stay dependency-free.
3. **Client API is high-level.** A `DeviceProxy` is constructed from an
   address — device name/alias resolved via the Tango Database (`TANGO_HOST`
   env var, falling back to `/etc/tangorc`), or `IOR:` / `corbaloc:iiop:` —
   and owns its connection internally (the Elixir `with_socket` shape).
   **Callers never supply a transport/channel type.** Transport pluggability
   is an *internal* seam we keep open, not something we design now: future
   transports arrive behind new API surface the way `subscribe_event`
   negotiates ZMQ endpoints over the GIOP path and then consumes events over
   a ZMQ socket. The crate boundaries below are what make that possible.
4. **Granularity**: zero-dds-style layers, one crate per layer, generated and
   hand-written code co-located per layer (the existing convention: non-IR
   runtime is hand-written — `cdr.rs`, `fragment.rs`).

## The workspace

```
rust/
├── Cargo.toml            [workspace] resolver=2, rust-version=1.75, publish=false
├── Cargo.lock            workspace lock (tango-codec/Cargo.lock deleted)
├── .gitignore            /target   (replaces tango-codec/.gitignore)
├── fixtures/             fixtures.json + giop_fixtures.json  (shared goldens)
├── tango-cdr/            L0  hand CDR runtime                 deps: —
├── tango-types/          L1  generated types + canonical      deps: tango-cdr
├── tango-giop/           L1  GIOP framing + fragmentation     deps: tango-cdr
├── tango-iiop/           L2  IOR/corbaloc + IIOP transport    deps: tango-cdr, tango-giop
├── tango-server-api/     L2  server contract (traits+facade)  deps: tango-cdr, tango-types, tango-giop
└── tango-client/         L3  async DeviceProxy                deps: tango-cdr, tango-types, tango-giop, tango-iiop
```

```
tango-cdr ◄── tango-types ◄─────────────── tango-server-api
    ▲              ▲                            ▲ (Dispatch re-export)
    └── tango-giop ┼───── tango-iiop        tango-giop
                   └───────── ▲──────────── tango-client
```

**`tango-zmq-events`** — BUILT (docs/18 C6/C7): the second pluggable transport,
a sibling of tango-iiop over tango-cdr/tango-types only (the ZMQ event wire is
CDR bodies in ZMQ frames; it does *not* use GIOP framing) — `src/wire.rs`
sans-io + `src/consumer.rs` behind feature `tokio`, per docs/18 axis 1.
**Async IIOP driver — BUILT** (docs/18 C0): `tango-iiop/src/tokio.rs` behind
feature `tokio`, driving the same sans-io `ClientConnection` core (no separate
`tango-iiop-tokio` crate was needed).

Later crates (still not now): **`tango-server`** — the runtime that
implements the tango-server-api contract and the docs/16 §B subsystems
(polling, locking, blackbox, admin device, event suppliers). `rust/tango-codec`
is deleted outright (publish=false, no external consumers; history preserved
via `git mv`).

## Where docs/16 lands — crate placement of the remaining surface

The point of the split is that every docs/16 subsystem already has a home
before it is built. Nothing below is wire-type work (the wire is complete);
it is API/runtime placed onto the crate graph.

### docs/16 §A — client level → `tango-client` (module map, as built through C9)

The whole `DeviceProxy` function table became the async op matrix of
tango-client, grouped as in docs/16. Concrete module map:

| docs/16 §A group | Module | Status |
|---|---|---|
| Connect / info | `device_proxy.rs` + `ops/info.rs` | ✅ built |
| Command | `ops/command.rs` | ✅ built |
| Attribute r/w | `ops/attribute.rs` | ✅ built |
| Pipe | `ops/pipe.rs` | ✅ built |
| Events | `events.rs` (subscribe API, registry) + `tango-zmq-events` (wire, consumer actor) | ✅ built |
| Polling ctl | `ops/polling.rs` (thin, forwards to `AdminDevice`) | ✅ built |
| Locking | `ops/locking.rs` (thin, forwards to `AdminDevice`) | ✅ built |
| Logging | `ops/logging.rs` (thin, forwards to `AdminDevice`) | ✅ built |
| Properties | `ops/properties.rs` (thin, forwards to `db.rs`) | ✅ built |
| Admin device | `admin.rs` (`AdminDevice(DeviceProxy)` newtype) | ✅ built |
| Database (§C) | `db.rs` (`DbDatum ⇄ Any` + read/write property + import/export vocabulary) | ✅ built (read path + registration writes; not yet the full 90-command surface — see docs/16 §C) |
| `AttributeProxy` | — | not started |
| `Group` (fan-out) | — | not started — see docs/18 "Group — gap analysis" |
| `ApiUtil` | `registry.rs` (`OnceLock` registry: connection handles + the one process `ConsumerHandle`) | ✅ built, deliberately minimal (decision 3: holds handles only, no ORB/engine) |

Notes:

- **Async calls** (`*_asynch` / `*_reply` / `CallBack`): collapsed away — the
  client is async-native, so cppTango's parallel calling convention is just
  the normal `async fn` surface. No separate API.
- **`AttributeProxy`**, **`Group`** (fan-out): still later modules of
  tango-client, layered on `DeviceProxy` — no new crates. `Group`'s gap
  analysis against cppTango's `Group`/`GroupElement` is now written up
  (docs/18, post-C9) so it is scoped before work starts.
- **Database client** (docs/16 §C, 90 `command_inout` commands): built as a
  `tango-client` module (`db.rs`), not yet promoted to its own `tango-db`
  crate — it needs no new wire machinery, only the `DbDatum` ⇄ `Any`
  marshalling and the command vocabulary. The read path plus device
  registration/property writes are proven; the rest of the 90-command
  surface (server/class/history queries beyond what `DeviceProxy::new`
  needs) is still open. `DeviceProxy::new(name)` resolution uses exactly one
  of these commands (`DbImportDevice`).

### docs/16 §B — server level → `tango-server` (future) on `tango-server-api`

`tango-server-api` (this pass) *is* "the required functions the runtime must
implement": the generated per-version `Device`…`Device_7` traits +
`dispatch_*` + the canonical `TangoDevice` facade. The future `tango-server`
runtime crate implements against it:

- **Author API** (`init_device`, `always_executed_hook`, `read_attr_hardware`,
  `dev_state`/`dev_status`, command factory) → the runtime's user-facing
  trait, projected onto `TangoDevice`.
- **Admin device (`DServer`)** — a second served device; all its polling/
  event/locking/lifecycle/logging/telemetry commands are `command_inout`
  handlers inside tango-server.
- **Subsystems as tango-server modules**: polling (`PollThread`/`PollRing`),
  locking, BlackBox (fed `ClntIdent` at the dispatch boundary — request
  context, not data; see docs/15 §C), logging/telemetry, forwarded
  attributes. The event *supplier* side lives in tango-zmq-events (below)
  with tango-server driving it.
- The server-side listening seam (accept/serve — Elixir's byte
  `Tango.Transport`) arrives with tango-server, as an `Acceptor` counterpart
  to tango-iiop's client `ClientConnection` (zero-dds shape).

### Events → `tango-zmq-events` (both directions)

One crate serves consumer (client subscriptions) and supplier (server side),
like the Elixir pair `Tango.Event`/`Tango.Event.ZmqBridge`. Wire facts
(proven from the BEAM, docs/04): rendezvous is a GIOP call — admin
`ZmqEventSubscriptionChange` returns a `DevVarLongStringArray` of heartbeat +
event endpoints and topic; then **heartbeat** = 3 ZMQ frames
`[topic, endian-byte, CDR(ZmqCallInfo)]` and **event** = 4 frames
`[topic, endian-byte, CDR(ZmqCallInfo), 8-byte 0xDEC0DEC0 padding +
CDR(AttributeValue_5 | DevErrorList) at offset 8]`. Ten event kinds incl.
`ALARM_EVENT` (docs/16). The crate needs only tango-cdr + tango-types for
the wire, plus a ZMQ socket dependency in its driver layer — kept out of
every other crate, which is exactly why it is a sibling transport. The
client-facing subscribe API stays in tango-client; the pluggable seam is
internal (decision 3).

### Per-crate manifest

| Crate | src/ | origin | tests/ |
|---|---|---|---|
| tango-cdr | `lib.rs` | `git mv src/cdr.rs` (hand) | — (inline) |
| tango-types | `lib.rs` (new shim), `generated.rs`, `canonical.rs`, `transforms.rs` | git mv ×3 + regen | `differential.rs`, `projection.rs`, `robustness.rs` |
| tango-giop | `lib.rs` (new shim), `dispatch.rs` (NEW hand), `giop.rs`, `fragment.rs` | git mv ×2 + regen | `giop.rs`, `fragment.rs` |
| tango-iiop | `lib.rs`, `ior.rs` (NEW), `connection.rs` (NEW), `blocking.rs` (NEW) | new hand | `ior.rs`, `capture_ingest.rs` (env-gated), `live_invoke.rs` (env-gated) |
| tango-server-api | `lib.rs` (new shim), `server.rs`, `facade.rs` | git mv ×2 + regen | `server_dispatch.rs`, `facade.rs` |
| tango-client | `lib.rs` (NEW scaffold) | new hand | inline unit tests |

Inner module names are kept (`tango_types::generated`, `tango_giop::giop`):
emitters keep emitting whole files under the same names, `lib.rs` files stay
tiny hand-written shims, and test-import edits stay mechanical. `serde_json`
remains dev-only everywhere.

## Design points

### 1. Breaking the one cross-layer edge: `Dispatch`

`giop.rs` imports exactly one thing from the server layer: `Dispatch`
(`Reply(Vec<u8>) | Fault(Vec<u8>) | Malformed(DecodeError) | UnknownOp |
UnsupportedCodec`). It is not IR-derived (a fixed prelude block in
`rust_server.ex`), depends only on `cdr::DecodeError`, and its variants map
1:1 onto GIOP reply statuses in `giop::frame_dispatch` — it *is* the neutral
"framed reply outcome" at the transport/servant boundary. So it moves to
hand-written `tango-giop/src/dispatch.rs`; the RustServer emitter drops the
enum and adds `pub use tango_giop::Dispatch;` so `server::Dispatch` paths
keep compiling. Result: tango-giop is self-contained; tango-server-api gains
one small dep on tango-giop (protocol below servant contract, as in zero-dds).

### 2. The sans-io connection (tango-iiop/src/connection.rs)

Quinn-style state machine, no I/O types anywhere:

```rust
pub struct ClientConnection { /* version, next_request_id, inbuf, outbuf,
                                 Reassembler, event queue, latched state */ }

impl ClientConnection {
    pub fn new(version: giop::Version) -> Self;
    /// Queue a Request frame (fragmenting if over max message size).
    /// Multiple requests may be in flight. Returns the request_id.
    pub fn submit_request(&mut self, object_key: &[u8], operation: &str,
                          body: &[u8]) -> u32;
    /// Bytes to write to the socket. None = nothing pending.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>>;
    /// Feed bytes read from the socket. Buffers partial frames, routes
    /// Fragment frames through the Reassembler, parses complete messages.
    pub fn handle_input(&mut self, bytes: &[u8]) -> Result<(), ConnectionError>;
    /// Drivers loop: read → handle_input → poll_event.
    pub fn poll_event(&mut self) -> Option<Event>;
}

pub enum Event { Reply(Reply), PeerClosed, MessageError }
pub struct Reply {
    pub request_id: u32,
    pub byte_order: ByteOrder,
    pub reply_status: u32,
    pub message: Vec<u8>,     // reassembled logical message
    pub body_offset: usize,   // message-origin-aligned
}
impl Reply { pub fn body_reader(&self) -> CdrReader<'_>; }
```

This is the runtime-agnostic seam: a blocking driver and a future tokio
driver both drive these four methods. Requirements that make async possible
later: no method blocks; writes are explicit via `poll_transmit`; in-flight
requests are keyed by `request_id`; errors latch instead of panicking.

### 3. The blocking driver (tango-iiop/src/blocking.rs) — built now

The only file that touches `std::net`:

```rust
pub struct TcpChannel { stream: std::net::TcpStream, conn: ClientConnection }
impl TcpChannel {
    pub fn connect(host: &str, port: u16, version: giop::Version) -> io::Result<Self>;
    pub fn connect_profile(p: &ior::IiopProfile) -> io::Result<Self>;
    /// submit → flush poll_transmit → loop { read → handle_input → poll_event }
    /// until the Reply with the matching request_id (fragmentation-transparent).
    pub fn invoke(&mut self, object_key: &[u8], operation: &str, body: &[u8])
        -> Result<connection::Reply, InvokeError>;
}
```

No transport *trait* is defined in this pass — neither here nor in a
dedicated crate. A trait spanning sync and async I/O does not unify, the
sans-io core already is the pluggable seam, and the client-facing seam (see
§5) is deliberately deferred.

### 4. IOR / corbaloc (tango-iiop/src/ior.rs) — new hand-written

A module, not a crate (promote later if the DB client or ZMQ need it
standalone). Mirrors `tango_ex/lib/tango/ior.ex` exactly; needs only
tango-cdr (an IOR is a CDR encapsulation with its own origin + 1-byte order
flag; walk TaggedProfiles, TAG_INTERNET_IOP = 0, skip 1.1+ components):

```rust
pub struct Ior { pub type_id: String, pub profiles: Vec<IiopProfile> }
pub struct IiopProfile { pub version: (u8, u8), pub host: String,
                         pub port: u16, pub object_key: Vec<u8> }
pub fn parse(s: &str) -> Result<Ior, IorError>;          // "IOR:<hex>"
pub fn parse_corbaloc(s: &str) -> Result<(IiopProfile, Vec<u8>), IorError>;
impl Ior {
    pub fn endpoint(&self) -> Option<&IiopProfile>;
    pub fn build(...) -> Ior;   pub fn encode(&self) -> String;
    pub fn idl_version(&self) -> u8;   // "IDL:Tango/Device_5:1.0" → 5
}
```

Golden test: one fixed IOR hex generated once from Elixir
`Tango.IOR.encode(Tango.IOR.build(...))` pasted as a `const` — a
cross-language differential without new fixture plumbing.

### 5. The client (tango-client) — high-level, scaffold only

Concrete `pub struct DeviceProxy` — **no transport/channel type parameter**.
Construction mirrors Elixir `Tango.DeviceProxy.new/2` and normal Tango usage:

- `DeviceProxy::new("sys/tg_test/1")` — device name or alias, resolved via
  the Tango Database: `TANGO_HOST` from the env var, falling back to
  `/etc/tangorc`; the Database is itself reached as a corbaloc-built device
  (`sys/database/2`), and name→IOR resolution is the `DbImportDevice`
  command (`command_inout`).
- `DeviceProxy::new("IOR:...")` / `DeviceProxy::new("corbaloc:iiop:...")` —
  the lower-level direct forms.

The proxy owns and lazily opens its connection internally (`with_socket`
shape); the IDL version comes from the IOR `type_id` and gates ops via a
version-guard helper ("op requires Device_N"). The client API is async
throughout (AFIT, rust ≥ 1.75, no tokio dependency in the scaffold).

Built in this pass: `new` dispatch, TANGO_HOST/tangorc discovery, database
corbaloc construction, IOR/corbaloc handling, version guard — all pure and
unit-testable. **Not** built: the op matrix (`command_inout`,
`read_attributes_5`, `write_attributes_4`, config, ping/state/status, …,
per the docs/16 §A table, with `device_proxy.ex` as the spec), the actual
`DbImportDevice` call (first entry of the op matrix; needs the
`DbDevImportInfo` Any decode), the internal transport seam formalization,
and ZMQ event subscription (`subscribe_event` → admin
`ZmqEventSubscriptionChange` rendezvous → `tango-zmq-events`). These are
named in the crate docs as follow-ups.

## Codegen retarget

`scripts/gen_rust.exs` is the only place that knows output paths; the
emitters return strings. Changes:

- **gen_rust.exs**: `out_dir` (line 97) → per-target dirs:
  `tango-types/src` (generated.rs, canonical.rs), `tango-server-api/src`
  (server.rs, facade.rs), `tango-giop/src` (giop.rs), `rust/fixtures/`
  (both fixture JSONs); update header comment + final summary output.
- **Emitter preamble strings** (literal one-block edits):
  - `rust.ex:421` → `use tango_cdr::{Cdr, CdrReader, CdrWriter, DecodeError};`
  - `rust_server.ex:192-193` → tango_cdr import +
    `use tango_types::generated::*;` + `pub use tango_giop::Dispatch;`,
    and **delete the Dispatch enum block** from the prelude (keep `Opaque`).
  - `rust_canonical.ex:179` — unchanged (same-crate `crate::generated`).
  - `rust_facade.ex:308-310` → `use tango_types::canonical::ProjectError;` /
    `use tango_types::generated::*;` / `use crate::server::*;` (unchanged —
    facade and server share tango-server-api).
  - `rust_giop.ex:613-614` → tango_cdr import +
    `use crate::dispatch::Dispatch;`
- **Hand files**: `fragment.rs` `use crate::cdr::…` → `use tango_cdr::…`
  (its `use crate::giop::…` stays); `transforms.rs` unchanged.
- **Check**: after retarget + regenerate, the diff on generated files must be
  *imports-only + the Dispatch-block removal*. Anything else is a bug.

**Fixtures** move to a shared `rust/fixtures/` because `fixtures.json` is
read by tests in two crates (tango-types and tango-server-api) — per-crate
copies would drift. Test loaders use
`Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/fixtures.json")`
(fine for publish=false, in-workspace-only crates).

## Test redistribution + new proofs

| Existing test | New crate | Edit |
|---|---|---|
| differential.rs, projection.rs, robustness.rs | tango-types | imports → `tango_types::…`/`tango_cdr`; `../fixtures/` |
| giop.rs, fragment.rs | tango-giop | `tango_giop::{giop, fragment, Dispatch}`, `tango_cdr`; `../fixtures/` |
| server_dispatch.rs, facade.rs | tango-server-api | `tango_server_api::…`, `tango_types::…`, `tango_cdr`; `../fixtures/` |

New (tango-iiop):

- **tests/ior.rs** — build→encode→parse round-trips, the Elixir golden
  const, corbaloc cases, the `idl_version` table (`Device`→1 … `Device_6`→6).
- **tests/capture_ingest.rs** — env-gated on `TANGO_CAPTURE_DIR` (no capture
  fixtures are committed yet; skip-note convention as in
  `device_proxy_live_tango_test.exs`). For each `*.giop.json` produced by
  `Tango.DeviceProxy.Capture`: decode request/reply `raw_hex`, run
  `parse_request`/`parse_reply` (reassembling if fragmented), assert
  request_id/operation/object_key/reply_status match the JSON metadata, and
  assert `ClientConnection::handle_input` on the raw reply bytes yields the
  identical `Reply` event. This is docs/15 §F.1 (capture ingestion) and
  feeds §F.3 (choose the primary framing version from observed captures;
  GIOP 1.0 stays a compatibility profile). Committing a small sanitized
  capture set is the follow-up that makes this test load-bearing.
- **tests/live_invoke.rs** — env-gated (e.g. `TANGO_LIVE_HOST`):
  `TcpChannel::connect` to localhost:10000, invoke a plain-CDR op
  (`_is_a("IDL:Tango/Device_5:1.0")` on the Database device is encodable
  without Any), assert NO_EXCEPTION + decodable body. Docs/15 §F.4 — the
  first Rust-client peer proof.

tango-client: unit tests only (constructor dispatch across the three address
forms, tangorc parsing from a test file path, version guard with a stub).

## Regen-idempotence guard (docs/15 §E — rides along)

`scripts/check_rust_regen.sh`: run `gen_rust.exs` via `scripts/mix.sh`, then
`git diff --exit-code` on the five generated files + `rust/fixtures/`.
Add `cargo fmt --check` only if fresh emitter output already passes it
(emitter output has never been fmt-gated — don't couple the guard to rustfmt
on day one).

## Task breakdown

Each task is independently executable and leaves the tree green.

| # | Task | Exit criterion |
|---|---|---|
| T0 | Land the in-flight working-tree changes (capture/GIOP work) as their own commit — the restructure must start clean; it touches the same files (`gen_rust.exs`, `cdr.rs`, `lib.rs`). | clean `git status` |
| T1 | Workspace skeleton: `rust/Cargo.toml` (+`workspace.dependencies`), `rust/.gitignore`, six member Cargo.tomls, hand `lib.rs` shims, `tango-giop/src/dispatch.rs` (enum verbatim from server.rs:30-36). | workspace parses (`cargo metadata`) |
| T2 | `git mv` all sources/tests/fixtures per the manifest; `git rm` tango-codec leftovers (`Cargo.toml`, `Cargo.lock`, `.gitignore`, `src/lib.rs`); delete local `target/`. | files at new paths, history preserved |
| T3 | Codegen retarget: gen_rust.exs paths + 4 emitter preamble edits; regenerate; verify diff is imports-only + Dispatch removal. | regen lands at new paths, imports-only diff |
| T4 | Hand-file + test import fixes (fragment.rs; 7 test files; `../fixtures/`). | `cargo test --workspace` green (all 7 suites) |
| T5 | tango-iiop `ior.rs` + `tests/ior.rs` (incl. the one-time Elixir-generated golden). | ior tests green |
| T6 | tango-iiop `connection.rs` (sans-io ClientConnection) + unit tests against `giop_fixtures.json` messages incl. a fragmented stream. | connection tests green |
| T7 | tango-iiop `blocking.rs` (TcpChannel). | compiles; exercised by T9 |
| T8 | `tests/capture_ingest.rs` (env-gated). | green with a fresh `TANGO_CAPTURE_DIR` from the Elixir live run |
| T9 | `tests/live_invoke.rs` (env-gated). | NO_EXCEPTION reply from live DB device |
| T10 | tango-client scaffold (`new` dispatch, TANGO_HOST + /etc/tangorc, database corbaloc, version guard) + unit tests. | client unit tests green |
| T11 | `scripts/check_rust_regen.sh`. | script exits 0 on a clean tree |
| T12 | Docs sync: docs/15 path refs (gap-table lines for giop/fragment, §E guard status, §F.1) + layer diagram; docs/13 emitter→file map. | docs match the tree |

Suggested commit grouping: **T0** · **T1–T4** (pure restructure, no new
features) · **T5–T10** (IIOP + client scaffold) · **T11–T12** (guard + docs).

## Risks

- **Dirty tree tangle** — T0 exists precisely because the in-flight work
  touches `gen_rust.exs`/`cdr.rs`/`lib.rs`.
- **Emitter/manual drift** — never hand-edit generated files during the move;
  all generated-file changes go through emitters + regen, checked by the
  imports-only diff assertion (and later T11).
- **AFIT MSRV** — `rust-version = 1.75` is the repo's first MSRV constraint;
  fallback is a boxed-future signature in the scaffold.
- **`../fixtures/` paths** assume in-workspace builds — acceptable
  (publish=false); note it in the fixture-loader comments.
- **capture_ingest is silently green** until captures are committed — tracked
  above as the §F.1 follow-up.
