# BEAM me up — a from-scratch, OTP-native Tango runtime

**This is a new phase, not a refactor.** Phases 01–07 proved that a pure-Elixir
process can speak Tango to stock clients: the CDR/GIOP data plane, IOR generation,
DB registration, ZMQ events, a full client (`Tango.DeviceProxy`), and a server
(`Tango.DeviceServer`) that Jive browses end-to-end including the whole TangoTest
type × format matrix (see `docs/07-toward-deviceserver.md`).

We learned two very different things in that work:

1. **The data plane is right.** The wire codecs are pure functions, validated
   byte-for-byte against cppTango/omniORB and locked by 86 ExUnit tests. They
   carry no process assumptions and need no rethinking.
2. **The runtime topology was shaped by "make the next stock client work,"
   not by design.** `Tango.DeviceServer` is one GenServer serializing every
   object (≈ cppTango's coarsest `BY_PROCESS` serialization), a hand-rolled
   accept loop with a `controlling_process` race, and event publishing that
   rides the request call-path. It works, but it is not what you would build if
   you started from OTP.

So this phase **starts the runtime over from first principles**, leaning all the
way into BEAM/OTP, and **reuses the proven codecs verbatim**. The MS0–MS6 server
is kept as a *reference oracle* — something to diff wire bytes and behavior
against — not as a thing we migrate in place.

> The throughline: cppTango re-implements an actor-with-supervision model in C++
> on top of omniORB's thread pool — monitors are mailbox serialization, polling
> threads are timers, `Init` is a restart, the event supplier is pub/sub. On
> BEAM those are the *substrate*. Leaning in makes the runtime **smaller and more
> honest**, not bigger.

## North star

A supervised OTP application where **a Tango device is a process**, distinct
devices run concurrently, a connection is a supervised entity, events flow over
pub/sub off the call path, and the whole thing is observable, crash-isolated,
and (eventually) distributable across a cluster — while emitting exactly the same
bytes the validated codecs already produce.

## Keep vs. rebuild

**Keep, untouched — the spec-conformance core (pure, already validated):**

| module | role |
|--------|------|
| `Tango.CDR` | GIOP CDR encode/decode, the full type matrix |
| `Tango.GIOP` | request/reply framing (both directions) |
| `Tango.IOR` | IOR build/parse/encode |
| `Tango.Event` | ZMQ heartbeat/event frame + CDR bodies |
| `Tango.AttrConfig` | canonical attribute-config model + projections |
| `Tango.DevState` / `Tango.DevFailed` / `Tango.MultiDevFailed` | shared semantic types |
| `Tango.Device` | the device behaviour (callbacks stay; lifecycle gets richer) |

These are the reason any of this is faithful. They move into the new tree as-is.

**Rebuild — the runtime (this phase):**

- the single dispatch GenServer → **a process per device**
- the hand-rolled `accept_loop` + unlinked `spawn` → **a real acceptor pool**
- request→reply dispatch → **a thin router** keyed by `object_key`
- `push_change_event` on the call-path → **pub/sub + poller + ZMQ bridge**
- implicit `Init` / no restart → **supervision = lifecycle**

The old `Tango.DeviceServer` stays in the tree as `legacy/reference` and remains
runnable, so we can point the same client tests at old and new and require
identical results.

## Target architecture

```
Tango.Server.Supervisor            (one per "device server" instance)
├── Tango.Device.Registry          Registry: object_key → device pid
├── Tango.Device.Supervisor        DynamicSupervisor of per-device processes
│     ├── sys/elixir/1             a GenServer = its own serialization domain
│     ├── dserver/<srv>/<inst>     the admin device, same shape
│     └── …                        every object is a supervised process
├── Tango.Dispatch                 object_key → device pid → callback (wire-agnostic)
├── Tango.Listener.Supervisor      one listener per {transport × wire} adapter
│     ├── Listener{Tcp, GiopCdr}   the classic stack (stock Tango clients)
│     │     └── Tango.Conn         1 per connection, supervised
│     ├── Listener{Local, Term}    in-VM callers (also the seam's proof + fast tests)
│     └── Listener{Quic, GiopCdr}  …future, same Dispatch
├── Tango.EventBus                 pub/sub fan-out (topic per device/attr.event)
│     ├── Tango.Attr.Poller        1 per polled attribute (timer + change-detect)
│     └── EventChannel adapters    ZMQ today; gRPC-stream/NATS/PubSub later
└── Tango.Telemetry                :telemetry handlers / dashboard
```

**Request flow:** a listener's `Tango.Conn` receives bytes, its **wire adapter**
decodes them into a semantic `%Tango.Op{}` (decoded Elixir terms, no wire types),
hands that to `Tango.Dispatch`, which resolves `object_key` through the Registry
and `GenServer.call`s the owning device process; the `%Tango.Reply{}` comes back
and the same wire adapter encodes it. No central lock, no shared `objects` map —
the device process *is* the lock for that device, and **it never knows which
transport or encoding the request arrived on.**

## Transports are plug-and-play (the trap we refuse)

Tango's original sin is **fusion**: CORBA welds marshalling (CDR), framing
(GIOP), transport (IIOP/TCP), addressing (IOR), and the object model into one
monolith. You cannot adopt a new transport — gRPC, QUIC, RDMA/ibverbs, shared
memory — without re-implementing the entire stack, which is exactly why Tango is
stuck on CORBA decades later. We refuse that by construction.

The rule: **a stable, wire-neutral semantic core in the middle; everything
wire-specific pushed into adapters behind narrow ports** (ports-and-adapters /
hexagonal). The core speaks Tango *operations over decoded values*, never bytes.

**The lingua franca — a Tango operation algebra in meaning-terms.** The seam
between adapters and core is a small set of structs carrying already-decoded,
transport-neutral values (the same canonical *meaning* representation phase 07
already uses: `{:dev_long, 42}`, attribute values whose `data_type` is `:dev_long`
not an integer, `Tango.AttrConfig`, `Tango.DevFailed`):

```
%Tango.Op.Ping{target}
%Tango.Op.CommandInout{target, command, argin}      # argin = typed value
%Tango.Op.ReadAttributes{target, names}
%Tango.Op.WriteAttributes{target, values}
%Tango.Op.GetAttributeConfig{target, names, version}
%Tango.Op.Subscribe{target, attribute, event_type}
…  →  %Tango.Reply{status, payload} | %Tango.Fault{...}
```

`Tango.Dispatch` and the device callbacks only ever see these. That the canonical
model already stores *meaning* rather than wire integers is what makes a second
codec possible at all — it was the right call for `AttributeConfig` versioning and
it is the right call here.

**Two ports (the adapter boundary):**

- **`Tango.Transport`** — connection-oriented byte/stream movement and nothing
  else: `listen`, `accept` → connection, `send`, `recv`/active, `close`, and an
  **endpoint descriptor** it can advertise (the reachable address). Adapters:
  `Tcp`, `Tls`, `Quic`, `Ibverbs`, `Local` (in-VM Erlang messaging), `Unix`.
- **`Tango.Wire`** — codec + framing: `decode(bytes) → {:request, %Op{}} |
  {:reply, …}` and `encode_reply/encode_request → iodata`. Adapters: `GiopCdr`
  (wraps the existing, validated codecs), `Grpc` (HTTP/2 + protobuf), `Term`
  (Erlang Term Format, for the `Local` transport).

A **Listener** is parameterized by a `{Transport, Wire}` pair. A protocol usually
fixes the pair (classic Tango = `{Tcp, GiopCdr}`), but the seam permits
`{Quic, GiopCdr}` (GIOP over QUIC) or `{Tcp, Grpc}` independently. Several
listeners run **at once over the same device processes** — stock GIOP/TCP for
existing clients, gRPC for new ones, `Local` for BEAM-native callers — none of
which the devices can tell apart.

**Addressing is a port too.** An IOR is CORBA-specific; generalize it to an
**`EndpointRef`** — "how to reach this object over transport X" — and let
registration map a Tango name → *one or more* endpoint refs. `Tango.IOR` becomes
the `GiopCdr`/IIOP implementation; a gRPC ref is a URL, an `Ibverbs` ref a
queue-pair address, a `Local` ref a registered name. (CORBA's own multi-profile
IOR already concedes that one object may be reachable several ways — we make that
first-class instead of accidental.)

**Events are a transport too.** ZMQ PUB/SUB is just one event channel; the
`EventChannel` port lets the poller publish to ZMQ today and gRPC streaming, NATS,
or cluster-wide `Phoenix.PubSub` later — the device emitting a change event
neither knows nor cares.

**Required first adapter:** `{Tcp, GiopCdr}` + `Tango.IOR` + a ZMQ `EventChannel`
— this *is* phase 07's behavior, now sitting behind the ports. The cheapest way
to *prove* the abstraction is real (not aspirational) is to land a trivial second
adapter early — `{Local, Term}` — which costs almost nothing, makes BEAM-local
clients and ExUnit dramatically faster, and forces the core to stay honestly
wire-neutral from day one.

## The serialization model becomes a topology, not a config

cppTango exposes `Util::set_serial_model(BY_DEVICE | BY_CLASS | BY_PROCESS |
NO_SYNC)` — a runtime knob over a monitor. On BEAM the same choices are just how
you lay out processes:

| Tango serial model | BEAM realization |
|--------------------|------------------|
| `BY_DEVICE` (cppTango default) | one process per device — **the default here, for free** |
| `BY_CLASS` | a process per class fronting its devices |
| `BY_PROCESS` | one process for the whole server (≈ the old `DeviceServer`) |
| `NO_SYNC` | dispatch read-only ops in a `Task` off the device process |

We get cppTango's default behavior with no monitor, no locking code, and as a
bonus: a slow callback on one device no longer blocks the others (the head-of-line
problem in the old single-GenServer server), and a device crash is isolated.

## Tango concept → OTP primitive

| Tango / cppTango | OTP / Elixir |
|------------------|--------------|
| per-device monitor (`TangoMonitor`, `BY_DEVICE`) | a GenServer per device (mailbox = the monitor) |
| omniORB thread-per-connection | a supervised process per connection (BEAM proc, not OS thread) |
| omniORB thread pool / acceptor | `ThousandIsland` (or `:ranch`) acceptor pool |
| `Init` command / device re-init | supervisor restart to a clean `init/1` |
| polling threads | a timer-driven `Poller` process per polled attribute |
| event supplier + push | `Phoenix.PubSub` / `Registry` topic → ZMQ bridge |
| HWM / event rate limiting | `GenStage`/`Flow` backpressure in the poll pipeline |
| servant lifecycle | `child_spec` + DynamicSupervisor |
| (none) | distribution, hot upgrade, `:observer`, `:telemetry` |

## BEAM-only superpowers (where omniORB structurally can't follow)

- **Distribution / HA:** swap `Registry` for `Horde.Registry` (or `pg`) and
  devices become relocatable across nodes — a Tango device server with failover.
  cppTango needs external orchestration for anything like this.
- **Observability:** `:telemetry` on every dispatch; a device's **mailbox length
  is a free, accurate load metric**; `:observer` / LiveDashboard shows the live
  topology. cppTango offers no such introspection.
- **Let-it-crash, observed:** malformed CDR crashes one `Tango.Conn`; the
  supervisor logs it, neighbors are untouched, and BEAM memory safety keeps it a
  *contained* crash (the security argument from phase 07). Supervision turns
  "contained" into "contained, observed, and recovered."
- **Hot lifecycle:** a device can be re-initialized (restart) or upgraded without
  dropping the listener.

## The device developer experience

A device should feel like a first-class Elixir citizen. `use Tango.Device` can
inject a `child_spec/1` and GenServer scaffolding so a device is literally a
supervised process you drop into a tree — the same ergonomics as `use GenServer`
or `use Phoenix.Channel` — while the existing callbacks (`read_attribute/2`,
`command_inout/3`, `attributes/1`, …) stay exactly as they are. `Tango.TangoTest`
becomes the reference device written in this idiom.

## Callback, Hardware, And Cache Boundary

The Tango runtime can own protocol fidelity, lifecycle, polling topology, event
fan-out, and backpressure, but it **cannot know how a device talks to hardware**.
At some point every real device crosses into user-defined code: `read_attribute`,
`write_attribute`, `command_inout`, and the same read path when a poller samples
an attribute. That boundary must be explicit.

The rule: **device callbacks are the semantic boundary, not necessarily the I/O
boundary**. A simple simulated or in-memory device can read directly from its
state. A real hardware-backed device should usually put slow or failure-prone I/O
behind a resource-specific worker, `Task.Supervisor`, port, NIF wrapper, GenServer,
or cache process. The Tango device process owns the Tango object state and
serialization semantics; a hardware worker owns the blocking I/O.

This matters most for polling. A polled attribute may call exactly the same user
read function that a client call does, but a slow hardware read must not be able
to consume the entire polling/event path for the device server. BEAM gives us the
right tools, so B4 should make the following semantics first-class:

- **bounded execution:** user reads/writes can run under explicit timeouts and
  supervised tasks/workers, with bounded concurrency per device or per hardware
  resource;
- **no unbounded overlap:** if a poll tick arrives while the previous hardware
  read for that same object is still in flight, the poller should skip, coalesce,
  or mark the cycle late rather than pile up work forever;
- **cache-aware reads:** a device may maintain a hardware cache updated by its own
  sampler, and `read_attribute` / pollers may return the latest cached value when
  that is the right semantic choice for the device;
- **quality and error semantics:** stale, timed-out, or failed reads should become
  `ATTR_INVALID`/`DevFailed`/error events with useful origin strings, not hung
  device processes;
- **observable pressure:** callback latency, queue depth, skipped polls, stale
  age, timeout counts, and publish queue size are telemetry, not hidden details.

So the architecture has three legitimate read modes, and device authors choose
which one matches their hardware:

| mode | shape | when it fits |
|------|-------|--------------|
| direct | callback reads state/hardware synchronously | fast, deterministic, local state or very cheap I/O |
| isolated fresh read | callback delegates to bounded worker/task and waits with timeout | hardware read is needed now, but must be isolated and timed |
| cached read | separate sampler updates cache; callback/poller returns latest value + quality/staleness | hardware is slow, bursty, shared, rate-limited, or should be polled user-side |

This is not a compromise on Tango fidelity. cppTango also separates polling
threads, device monitors, and event suppliers; we are making those responsibilities
visible in OTP terms instead of hiding them inside a thread pool.

## Fidelity discipline (non-negotiable)

This is a topology rebuild, **not** a protocol change. The guardrails:

1. **The wire bytes do not change.** Everything goes through the same
   `Tango.CDR`/`Tango.GIOP`/`Tango.Event` codecs. cppTango remains the de-facto
   spec; match its bytes and any stock client works.
2. **The ExUnit oracle gates everything.** Our validated `Tango.DeviceProxy`
   talks to the *new* tree over real sockets exactly as it talks to the old
   server. The phase is "done at step N" only when the new tree passes the full
   suite the old server passes — plus live Jive/PyTango.
3. **Old vs. new diff.** Because the old `DeviceServer` stays runnable, any
   behavioral question can be answered by pointing the same client at both and
   comparing replies byte-for-byte.

## Milestone ladder (phase 08)

- **B0 — skeleton tree + reuse the core:** `Tango.Server.Supervisor` boots
  `Registry` + `Device.Supervisor` + a minimal `Listener`, serving one device
  through a per-device process. Goal: the existing client identity/command/attr
  tests pass against the new tree unchanged.
- **B1 — the adapter boundary + real acceptor:** define the `Tango.Transport` and
  `Tango.Wire` ports and the `%Tango.Op{}`/`%Tango.Reply{}` algebra; implement the
  `{Tcp, GiopCdr}` adapter behind them on a real acceptor (`ThousandIsland`/
  `:ranch`), so the `controlling_process` race and the 5 s `GenServer.call`
  coupling both disappear. `Tango.Dispatch` now sees only semantic ops.
- **B1.5 — prove the seam with `{Local, Term}`:** a trivial in-VM transport + ETF
  wire adapter feeding the same `Tango.Dispatch`. Near-zero code, makes ExUnit and
  BEAM-local clients fast, and *forces* the core to stay wire-neutral from the
  start (the cheapest possible proof the abstraction is real).
- **B2 — process per device (`BY_DEVICE`):** router resolves `object_key` via the
  Registry to the device instance; multi-device concurrency; crash isolation +
  supervised restart as `Init`. Diff against old server for parity.
- **B3 — events off the call path:** `EventBus` (PubSub/Registry) + a `Poller`
  per polled attribute + a `ZmqBridge`; heartbeat as its own process. Re-validate
  the live ZMQ event round-trip from phase 07.
- **B4 — backpressure pipeline:** the poller owns a bounded per-attribute read
  lane: a slow `read_attribute` runs outside the poller process, overlapping ticks
  are skipped/coalesced, timeouts become Tango poll errors, and late replies are
  observed instead of published as stale changes. This milestone also defines the
  user-callback/hardware isolation rules above: bounded callback execution,
  stale-cache semantics, and telemetry/status for slow hardware. The shared event
  supplier is still the right place for `GenStage`/`Flow` HWM/rate semantics once
  multiple event-channel consumers need downstream demand.
- **B5 — lifecycle + observability — DONE.** `[:tango, :dispatch]` spans at the
  single router funnel; `use Tango.Device` injecting overridable defaults for the
  optional callbacks + static-introspection caching (`introspection: :static` by
  default — folds in finding #9, so a device declares only `init`/`name`/`dev_state`);
  explicit `Init` as an *in-place* re-init (re-runs `mod.init/1` in the holder,
  keeping the pid / Registry entry / subscriptions — cppTango's reconnect-free Init;
  the supervised restart stays the crash path); and the observability dashboard
  delivered as a **sidecar**, not a spine change — a `:tango_ex` OTP application owns
  a process-global `Tango.Instances` registry every `Tango.Server` joins at boot;
  `Tango.Observe` turns that into a live, non-perturbing read model (devices +
  pollers across all instances, mailbox length as the free load metric); and the
  *opt-in* `Tango.Dashboard` mounts Phoenix.LiveDashboard (on Bandit/ThousandIsland)
  with a custom Tango page + `Telemetry.Metrics` over the dispatch spans, binding a
  port only when started so the wire-neutral core never depends on a web framework.
- **B6 — distribution / HA:** `Horde`/`pg` registry, relocatable devices, a
  multi-node device server — the capability omniORB cannot offer.
- **B7 — a real second wire (proof at scale):** a `Grpc` or `Quic` adapter behind
  the same ports, advertising its own `EndpointRef`, serving the *same* device
  processes concurrently with the classic GIOP/TCP stack. The payoff the whole
  port design exists for.

## Open decisions (to settle as we go)

- **Acceptor:** `ThousandIsland` (pure Elixir, modern, powers Bandit) vs `:ranch`
  (Erlang, powers Cowboy) vs keep a hand-rolled but *correct* acceptor (no new
  dep). Leaning `ThousandIsland`.
- **Event fan-out:** `Phoenix.PubSub` (standalone, no Phoenix) vs a `Registry`
  duplicate-key topic (lighter, no dep) vs `pg` (built-in, distribution-ready).
- **Distribution:** `Horde` vs plain `pg` + `:global` for the registry.
- **Device shape:** behaviour + holder process vs `use Tango.Device` making the
  device itself the GenServer.
- **Port granularity:** two ports (`Transport` × `Wire`, independently
  composable) vs one combined "endpoint adapter" per protocol. Leaning two ports
  for composability, accepting that some pairs (e.g. `{Tcp, Grpc}`) may never be
  built.
- **Op algebra surface:** how thin the `%Tango.Op{}` set can be while still
  carrying every Tango operation losslessly across CDR *and* a non-CORBA codec.

These are dependency/ergonomics/seam-placement calls, not protocol calls — none
of them touch the validated wire bytes the classic adapter emits.
