# Toward a Tango device server (`Tango.DeviceServer`)

**North star.** A pure-Elixir Tango device server — the server-side mirror of
`Tango.DeviceProxy` — that stock Tango clients (cppTango/omniORB, PyTango) can
call, read/write attributes on, and subscribe to events from, without linking
omniORB or running orber. The user-facing shape is a `Tango.Device` behaviour
(the analogue of subclassing cppTango's `DeviceImpl`) served by
`Tango.DeviceServer`.

This reuses everything the client proved: the same `Tango.CDR` data plane, the
same GIOP message layout (now parsed/encoded in the reverse direction), the same
`Any`/`AttrValUnion`/`DevFailed` machinery, and the proven BEAM ZMQ PUB (S8) for
events.

## Server-side surface (what a real device server needs)

| step | capability | maps to | status |
|------|------------|---------|--------|
| 1 | **GIOP server transport** — accept TCP, parse Request, encode Reply | S2/S12 | ✅ slice 1 |
| 2 | **Device identity ops** — `ping`/`name`/`state`/`status` | S2 | ✅ slice 1 |
| 3 | **`Tango.Device` behaviour + object adapter** (object_key → device) | — | 🟡 single device |
| 4 | `command_inout` dispatch (decode in-`Any`, encode out-`Any`) | S1/S2 | ✅ device callback + DevFailed |
| 5 | `read_attributes_5` / `write_attributes_4` (serve `AttrValUnion`) | S3 | ✅ read/write data plane + `get_attribute_config_5` (cppTango-faithful defaults); full type matrix + SCALAR/SPECTRUM/IMAGE (MS6) |
| 5b | command introspection (`command_list_query_2`/`command_query_2`) | S2 | ✅ device-declared |
| 6 | raise `DevFailed`/`MultiDevFailed` as GIOP user exceptions | S6 | ⬜ |
| 7 | **IOR generation** (advertise host/port/object_key/type_id) | S9/S12 | ✅ `Tango.IOR.encode/build`, `DeviceServer.ior/2` |
| 8 | **Database registration** (`DbExportDevice`) so names resolve | S9 | ✅ live: register + resolve-back through the real DB |
| 9 | **Admin device** (`dserver/...`) + `ZmqEventSubscriptionChange` | S10 | ✅ admin served+registered; `ZmqEventSubscriptionChange` returns live PUB rendezvous |
| 10 | **Event publishing** (ZMQ PUB heartbeat + event frames) | S8 | ✅ chumak PUB sockets + heartbeat + `push_change_event`; client SUB round-trip validated |
| 11 | **GIOP 1.2 request parsing** (stock omniORB/PyTango clients) | S12 | ⬜ |

## Milestone ladder

1. **MS0 — GIOP server + identity (done):** `Tango.DeviceServer` listens, accepts
   GIOP 1.0, dispatches to a `Tango.Device` module, and answers `ping`,
   `_get_name`, `_get_state`, `_get_status`; unknown ops / wrong object key →
   CORBA system exceptions. Validated by our own `Tango.DeviceProxy` over real
   sockets (loopback corbaloc).
2. **MS1 — command_inout (done):** the server decodes the request `Any`, calls
   the optional `Tango.Device.command_inout/3` callback (which may mutate state),
   and encodes the `{:ok, argout, state}` result `Any`; `{:error, %DevFailed{},
   state}` (or no callback) becomes a GIOP user exception. Validated over real
   sockets: our client `command_inout` round-trips `Echo` (DevString), stateful
   `Increment` (DevLong, counter persists across calls), and an unknown command →
   `%Tango.DevFailed{reason: "API_CommandNotFound"}`.
3. **MS2 — attributes & introspection (in progress):** `Tango.Device` gained
   optional `commands/1`, `attributes/1`, `read_attribute/2`, `write_attribute/3`
   callbacks. The server now serves `command_list_query_2`/`command_query_2`
   (device-declared `DevCmdInfo_2`), `read_attributes_5` (builds `AttributeValue_5`
   from the attribute spec's `data_type` + the read value; invalid attrs come back
   `ATTR_INVALID` with a `DevErrorList`), and `write_attributes_4` (decodes
   `AttributeValue_4`, calls `write_attribute`, raises `MultiDevFailed` on error).
   The advertised type_id is now `Device_5` so stock clients use the modern `_5`
   interface (matching our codecs). Still **open: `get_attribute_config_5`** (the
   big `AttributeConfig_5` struct) — needed before Jive's attribute panel can
   list/show attributes.
4. **MS3 — IOR + stock-client interop:** **IOR generation done**
   (`Tango.IOR.encode/build`, `DeviceServer.ior/2`; round-trips through
   `Tango.IOR.parse`, and the server's own IOR drives our client end-to-end). The
   IOR advertises **IIOP 1.0**, so a stock omniORB client should negotiate GIOP
   1.0 from the profile and reach our 1.0 server *without* GIOP 1.2 parsing —
   to be confirmed with the Q2 omniORB C++ harness via `string_to_object(ior)`.
   GIOP 1.2 request parsing remains a fallback if a client insists on 1.2.
5. **MS4 — Database registration (done):** our server, acting as a *client*
   reusing `command_inout`, registers itself in the live Database via
   `DbAddDevice` (`[server, name, class]`) then `DbExportDevice`
   (`[name, ior, host, pid, version]`); `register/2` runs both, `unregister/2`
   (`DbDeleteDevice`) cleans up. Proven live end-to-end: our Elixir server
   registers `sys/elixir/1` in the real cppTango DB, our client then resolves
   that name **through the real Database** (DbImportDevice -> our exported IOR)
   and calls `ping`/`name`/`state`/`status` on our server; the DB is left clean.
   Still open for *stock-client* (PyTango) name-based interop: PyTango's
   `DeviceProxy` construction may call ops we don't serve yet (`info`,
   attribute config) — that overlaps MS1/MS2.
6. **MS5 — admin device + events (done, pending live Jive):** the admin device's
   `ZmqEventSubscriptionChange` lazily starts two chumak PUB sockets (heartbeat +
   event), starts a periodic heartbeat, and returns the `DevVarLongStringArray`
   rendezvous our `Tango.EventSubscription` parser already understands.
   `DeviceServer.push_change_event/2` PUBs a 4-frame Tango event (the cppTango
   `0xDEC0DEC0`-padded, offset-8 `ZmqAttributeValue_5` body). Validated live over
   chumak: our `DeviceProxy` subscribes via the admin command, our client SUBs the
   event endpoint, and decodes a pushed `reading` change event. Topic strings are
   built like `ZmqEventSupplier::create_full_event_name`; the subscribing client
   filters on the topic we return, so they stay self-consistent. Still open:
   confirm a stock JTango/Jive client subscribes end-to-end.

7. **MS6 — TangoTest parity (done):** `Tango.TangoTest` is a pure-Elixir
   reimplementation of cppTango's stock TangoTest device, exercising the full
   type × format surface. This drove completing the **type matrix** in the data
   plane: the `AttrValUnion` encode side gained the discriminators the decode
   side already had (`ATT_USHORT`/`ATT_ULONG`/`ATT_ULONG64`/`ATT_STATE`); the
   command `Any` carrier (`enc_any`/`dec_any`) gained every remaining scalar
   (`DevUShort`/`DevULong`/`DevUChar`/`DevLong64`/`DevULong64`) and array type
   (`DevVar{Short,UShort,ULong,Long64,ULong64,Float,Boolean}Array`,
   `DevVarDoubleStringArray`) — each as a TypeCode alias over a CORBA primitive
   (`tk_ushort`/`tk_ulong`/`tk_longlong`/`tk_ulonglong` were added). The server
   gained format-aware read dims (`SCALAR`/`SPECTRUM`/`IMAGE`, row-major image
   flattening) and `attr_union` coverage for all types. `Tango.TangoTest`
   declares, for every scalar type, a `<type>_scalar` (memorized RW),
   `<type>_scalar_ro`, `<type>_spectrum`, and `<type>_image`, plus
   `enum_scalar`, `encoded_scalar`, and a `no_value` that returns `ATTR_INVALID`
   — and an echo command per type. Validated by `Tango.DeviceProxy ↔ TangoTest`
   over real sockets: reads of every scalar type, spectra, a 2×2 image, the
   enum/encoded specials, write→read round-trips, and command echoes for
   scalars, arrays, and both `DevVar*StringArray` structs. Run it with
   `scripts/run_tango_test.exs` for live Jive/PyTango browsing.

## Validation strategy

Same as the client: deterministic ExUnit first (our `DeviceProxy` ↔ our
`DeviceServer` over real TCP is a tight, fast loop and a strong oracle because
the client is already validated against live cppTango), then live cross-checks
with stock omniORB/PyTango clients once IOR + GIOP 1.2 land (MS3).

## Design notes

- `Tango.DeviceServer` is a `GenServer` that owns the listen socket and the
  device state; it spawns an acceptor process and one process per connection.
  All device callbacks run inside the GenServer, so implementations need no
  locking (mutating commands/attributes will return `{result, new_state}`).
- GIOP/CDR alignment on the reply side uses `CDR.encode_at(12, …)` so 8-byte
  return values align to the message origin, exactly as the client does for
  request args and as the loopback test replies already did.
- `Tango.DevState` is now shared by client and server (single source of the enum
  order / wire codes).

### Versioned ops: one canonical model, N projections (the template)

Tango's IDL is **additive** — `AttributeConfig_2 ⊂ _3 ⊂ _5`, `command_inout` ⊂
`_2` ⊂ `_4`, etc. — and nothing is ever removed, so a Device_5 server must answer
the *union* of every historical version. cppTango handles this by filling the
richest struct and copying fields down with bespoke
`AttributeConfig_5_2_AttributeConfig_3`-style converters (one per version pair).

We formalize the same "implement the latest, subtract to get the older" idea, but
from one level higher:

1. **Canonical model** (`Tango.AttrConfig`) — a struct that stores the *meaning*,
   not a wire form. `data_type` is `:dev_long`, not an integer; `from_spec/1`
   fills cppTango defaults once.
2. **Projections** (`CDR.enc_attribute_config_5` / `_2`, …) — each is a pure
   `π_N : model -> Wire_N`. The single `CDR.cmd_arg_code/1` maps the meaning atom
   onto the Tango `CmdArgType` integer at the wire boundary (its inverse is used
   on decode), so the meaning→wire mapping is defined exactly once.
3. **Dispatch** maps op name -> projection. Adding a legacy/new version (e.g.
   `get_attribute_config_3` or a future Device_6) is one ~15-line projection, not
   a new model and not an N² web of converters.

Why this beats both cppTango's approach and a per-op reimplementation: storing the
*meaning* survives semantic-versioning traps (the `data_type` field carries the
`CmdArgType`, distinct from the `AttrValUnion` discriminator — a straight
field-copy would have propagated the wrong convention), and the legacy ops carry
no parsing of their own, so the **attack surface stays small** (input validation
lives once in the model builder; old paths are trivial pure functions). New legacy
ops are added **only when a real client calls them** — breadth of compatibility
without breadth of attackable, under-fuzzed code. The attribute-value family
mirrors this: `enc_attribute_value_4` is just `_5` with the `data_type` field
dropped — a projection.
