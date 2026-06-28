# Findings — large refactors to look into (post-B4 review)

A four-angle cleanup review (reuse / simplification / efficiency / altitude) over the
phase-08 runtime turned up a set of changes too large or too architectural to fold
into a cleanup pass. The small, behavior-neutral wins were applied directly; this
file records the **deeper refactors worth doing as their own reviewed changes**, so
they are not lost.

Guardrails that shaped this list (`docs/08-beam-me-up.md`): the validated codecs
(`CDR`/`GIOP`/`IOR`/`Event`/`AttrConfig`) and `Tango.DeviceServer` (the frozen
reference oracle) are **kept untouched**; `device/ops.ex` mirroring the oracle is an
**intentional from-scratch fork**, not accidental duplication. Several items below are
therefore phrased as "extract a shared *new* module," never "call the frozen oracle."

Each item: the problem, the concrete cost, and a direction. Roughly ordered by
value-to-risk.

---

## 1. One wire op-table for `giop_cdr` (decode + encode co-located)

**Where:** `lib/tango/wire/giop_cdr.ex`.

**Problem.** The operation-name → `%Op{}` decode and the operation-name → reply
encoder are two parallel string-keyed dispatches in physically separated `case`
groups, anchored only by the `@command_inout` membership constant. Adding or renaming
an operation means editing both halves in lockstep.

**Cost.** Forgetting the encode side yields a `FunctionClauseError` at *reply* time,
not decode time — a silent, late failure. Two sources of truth for "what ops exist."

**Direction.** A single operation table — one row per wire op carrying
`{decoder, encoder, op_struct}` (a map or a list of records both functions fold over)
— so the read and reply halves of an op cannot drift. This is the "one row per wire
op" shape the port already wants. Touches a validated module, so it must be a
byte-for-byte-preserving refactor gated by the full oracle suite.

## 2. Declarative table for the built-in `State`/`Status`/`Init` surface

**Where:** `lib/tango/device/ops.ex`.

**Problem.** The built-in command/attribute surface is special-cased in ~4 independent
places: a downcased `command` switch, a `builtin_commands/0` info list, a
`read_one_attribute` downcased switch, and `builtin_attribute_specs/0`. The CmdArgType
codes and metadata are restated per site.

**Cost.** A change to how (e.g.) `State` is typed must be made in 2–4 spots that don't
reference each other.

**Direction.** One declarative table of built-ins (name, arg types, value-producer)
that *both* the introspection lists and the runtime read/command paths derive from —
the same "rich model projected down" discipline `AttrConfig` already applies to
config. Note: `ops.ex` is the intentional oracle fork, so this generalizes the fork
internally rather than sharing with `device_server.ex`.

## 3. Drive admin commands from a table; let generic `Ops` own "not found"

**Where:** `lib/tango/server/admin.ex` vs `lib/tango/device/ops.ex`.

**Problem.** The admin device declares its commands once in `commands/0` (with arg
codes) and implements them again as separate `command_inout` string clauses, and
re-implements the `API_CommandNotFound` fallthrough that `Ops.dispatch_user_command`
already produces for any `Tango.Device`. Two sources of truth for "what commands
exist."

**Cost.** Every new admin command is edited in two places; the not-found plumbing is
duplicated.

**Direction.** A `command → handler` table the admin supplies, with the generic `Ops`
path owning the not-found fault. (The Add/Upd polling-clause duplication and the
single-error `DevFailed` builders here were *already* collapsed in the cleanup pass —
`polling_lstring/3` and `Tango.DevFailed.error/3`.)

## 4. A shared event-rendezvous schema

**Where:** `lib/tango/event/zmq_bridge.ex` (build) and
`lib/tango/event_subscription.ex` (parse).

**Problem.** The `DevVarLongStringArray` rendezvous is encoded twice — built
positionally in `ZmqBridge.subscription_reply/3` and parsed positionally in
`EventSubscription.from_reply/2` — with the lvalue index meanings
(`tango_lib, idl_version, sub_hwm, …`, plus `@zmq_release`/HWM magic numbers) and the
svalue ordering restated as raw positions in two modules.

**Cost.** A layout change requires keeping a hand-written builder and a hand-written
`Enum.at`/`Enum.split` parser in sync; the bridge and any other emitter can diverge on
what release/HWM the rendezvous advertises.

**Direction.** One structural definition of the rendezvous array (field order + the
constant lvalue codes in a single place) that the bridge encodes from and the
subscription decodes into — again the model-then-projection split `AttrConfig` uses.

## 5. A `Tango.AttrValue` for attribute-value shaping

**Where:** `lib/tango/event.ex` and `lib/tango/device_proxy.ex` (and, as a fork,
`device/ops.ex` / `device_server.ex`).

**Problem.** The AV5 read-portion slicing (`r_dim` `dim_x/dim_y` count rule, binary/
list slice, `[v],:SCALAR -> v`) exists independently in `event.ex` (`event_value` +
helpers) and `device_proxy.ex` (`attribute_value` + helpers). The `:dev_* -> :ATT_*`
union-tag map and `unwrap_union_value` likewise exist in both `ops.ex` and the frozen
oracle.

**Cost.** Two (or three) copies of value-shaping logic that must stay in sync; the
`:dev_*`→`:ATT_*` tag map lives away from the `Tango.CDR` layer that consumes it.

**Direction.** A small shared `Tango.AttrValue` (read-slice / format / union-tag) that
the *non-frozen* live modules call. Respect the boundary: the frozen oracle keeps its
copy; the new tree consolidates onto the shared helper. Lowest-risk slice first:
`event.ex` ↔ `device_proxy.ex` read-slice/format (both live, both covered by tests).

## 6. `Event.Topic` should own fqdn-prefix derivation

**Where:** `lib/tango/server.ex` (`default_fqdn_prefix/1`) vs `lib/tango/event/topic.ex`.

**Problem.** The `"tango://127.0.0.1:10000/"` fallback prefix and the prefix *format*
(scheme, trailing slash) are baked into the supervisor, while `Event.Topic` is the
module that owns every other topic-string rule.

**Cost.** Two modules must agree on the prefix format; the knowledge lives in the wrong
one.

**Direction.** Let `Event.Topic` derive the prefix from a `TANGO_HOST`; the server
passes a host, not a pre-formatted prefix.

## 7. Normalize argout to a typed value at the meaning boundary

**Where:** `lib/tango/wire/giop_cdr.ex` (`enc_argout`) + the `Tango.Device` contract.

**Problem.** The "`nil` = DevVoid, bare binary = DevString, else typed" argout
convention is a *meaning-level* decision currently encoded in the GIOP/CDR adapter (the
`Term` adapter bypasses it entirely), even though every device relies on it as part of
the op algebra's contract.

**Cost.** Changing the convention means editing a wire adapter, not the algebra; a
second non-CORBA codec must re-assert or re-derive the same rule.

**Direction.** Normalize argout to an explicit typed value at the `Reply`/`Ops`
boundary, leaving each wire adapter to encode a fully-typed value with no convention of
its own. This is also the cleanest enabler for B7's second wire.

## 8. Where bounded concurrency really belongs (beyond per-attribute `max_in_flight`)

**Where:** `lib/tango/attr/poller.ex` (now implemented) + future device/resource layer.

**Context.** B4 added an enforced per-attribute `max_in_flight` lane (ref-keyed
in-flight set, coalesce-when-full, abandon-on-timeout, stale-result guard). That bounds
*one attribute's* overlap. But a single device GenServer serializes reads anyway, and
real hardware back-pressure is usually a *per-device* or *per-resource* budget, not
per-attribute.

**Direction (forward-looking, B4/B5).** A per-device (or per-hardware-resource) read
lane — a `Task.Supervisor` with `max_children`, or a small worker pool the device
owns — that all of that device's pollers and client reads draw from, so the budget is
set where the resource constraint actually lives. The per-attribute poller keeps owning
status / change detection / publication; it submits reads to the shared lane. This is
the "isolated fresh read" / "cached read" boundary from `docs/08` made concrete.

## 9. Static introspection caching as a `use Tango.Device` concern (B5) — DONE

**Resolved (B5).** `use Tango.Device` now defaults to `introspection: :static`, and
`Tango.Device.Server` calls `attributes/1`/`commands/1` once at `init` (and once per
explicit `Init`), caching the result in `obj`; `Tango.Device.Ops` reads the cache via
`resolved_attributes/1`/`resolved_commands/1` (sentinel `:dynamic` falls back to a live
callback for opt-out and plain `@behaviour` devices). `tango_test.ex` dropped its
hand-rolled `attrs:`/`cmds:` cache. Original note kept below for context.

**Where:** all `Tango.Device` implementations (fixed locally in `tango_test.ex`).

**Problem.** `attributes/1` and `commands/1` are state-independent for most devices but
were rebuilt on every read/config/command query (TangoTest rebuilt a 46-entry matrix
each call). Fixed in `tango_test.ex` by caching at `init` with a bare-state fallback.

**Direction.** Fold this into the B5 `use Tango.Device` macro: cache static
introspection once at init for any device, so every device gets it for free instead of
hand-rolling the cache. Ties directly into the planned `use Tango.Device` ergonomics.

## 10. Retire / relocate the legacy `Tango.AdminDevice`

**Where:** `lib/tango/admin_device.ex`.

**Problem.** It is referenced only by the frozen `device_server.ex`, duplicating
`Server.Admin`'s `QueryDevice`/`QueryClass`/`DevPollStatus` surface with a *static*
device list (vs the live Registry). It is effectively frozen-by-association but not
labelled so — inviting edits to the wrong admin.

**Direction.** When the frozen-oracle dependency is cut, delete it; until then, mark it
NOTE-ONLY/frozen so `Server.Admin` is the only editable admin surface.

---

## Deferred behavior-sensitive items (→ `/code-review`, not cleanup)

- **Per-tick `publish_status`** rebuilds a status map and writes the poll registry on
  every tick/transition, though it is only read on-demand by `DevPollStatus`. Moving to
  an on-demand `GenServer.call` (or a throttled write) is an efficiency win but changes
  the status-delivery mechanism — review separately.
- **`ctx` placement** — server-instance-global `ctx` (server_id/host/version/doc_url)
  is copied into every device process and threaded through every `Ops.handle/3`, though
  only a few ops use it. Consider fetching it from one place for the ops that need it.
