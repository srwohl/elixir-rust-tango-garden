# Toward a prototype `Tango.DeviceProxy`

**North star.** A minimal Elixir `Tango.DeviceProxy` that connects to a Tango
device and does the everyday things a Tango client does:

```elixir
{:ok, dev} = Tango.DeviceProxy.new("sys/tg_test/1")
Tango.DeviceProxy.ping(dev)
Tango.DeviceProxy.read_attribute(dev, "double_scalar")
Tango.DeviceProxy.command_inout(dev, "DevString", "hi")
Tango.DeviceProxy.subscribe_event(dev, "double_scalar", :change)
```

Reaching it forces us through the surfaces in a useful order. Crucially,
`DeviceProxy` is **client-side** — the reverse of Q2 (which was Elixir as a
CORBA *server*). So the new core unknown is *Elixir as a CORBA/GIOP client*.

## Client-side path (what DeviceProxy needs)

| step | capability | maps to | status |
|------|------------|---------|--------|
| 1 | **Resolve address → endpoint** (parse IOR/corbaloc: host/port/object_key) | S9/S12 | ✅ |
| 2 | **GIOP client transport** — build Request, TCP, parse Reply | S2/S12 | 🟡 real calls work |
| 3 | **CDR for call args/returns** | S1 | 🟡 Any slice works |
| 4 | `ping` / `state` / `name` / `info` | S2 | 🟡 `ping`/`state`/`name` |
| 5 | `command_inout` (carries `any`) | S2 | 🟡 `DbImportDevice` |
| 6 | `read_attribute` / `write_attribute` (`AttrValUnion`) | S3 | 🟡 read+write live; read dispatches Device_5/_4 by idl_version |
| 7 | **Name resolution via the Database** (`TANGO_HOST` → IOR) | S9 | ✅ |
| 8 | `subscribe_event` (ZMQ) | S8 | ✅ live: subscribe + chumak SUB receive + decode AttributeValue_5 |

For early milestones we **shortcut step 7** by handing the proxy a direct IOR or
corbaloc (exactly the rendezvous Q2/S8 used). The first live target is now the
cppTango Database device itself: `corbaloc:iiop:localhost:10000/database`.

## Two transport roads (same choice as everywhere)

- **Plain road** — hand-build GIOP Request/Reply on top of `Tango.CDR`, raw
  `:gen_tcp`. Dependency-free; the real prize; what makes DeviceProxy idiomatic.
- **orber road** — start orber as a client in the Elixir node,
  `:corba.string_to_object(ior)`, call the generated stub. Fast path to a working
  prototype; also an oracle for the plain road.

We'll likely get a **working** prototype via the orber road first, then reimplement
the transport the plain way, keeping the `Tango.DeviceProxy` API identical via a
`Tango.Transport` behaviour.

## Milestone ladder

1. **M0 — IOR parsing** (done): `Tango.IOR.parse/1` extracts
   host/port/object_key/type_id from a stringified IOR, validated against the
   real Tango IOR from Q2. `Tango.DeviceProxy.new_from_ior/1` builds a proxy that
   *knows where to connect*.
2. **M1 — first client call** (done enough to build on): `Tango.DeviceProxy` can
   now connect over the plain-GIOP road and invoke `ping`, `_get_name`, and
   `_get_state`. Verified against the live cppTango Database at
   `corbaloc:iiop:localhost:10000/database`.
3. **M2 — command_inout + name resolution** (in progress): plain Elixir invokes
   `command_inout("DbImportDevice", DevString)` on the live Database, decoding
   the returned `Any<DevVarLongStringArray>`. `DeviceProxy.new/2` now imports
   arbitrary names through the Database. With `sys/tg_test/1` exported, the full
   path works: name → DB import → IOR parse → live proxy → `DevString`/`DevVoid`.
   Next: broaden `Any` carriers and start attribute reads.
4. **M3 — read_attribute** against a real device (needs `AttrValUnion`).
5. **M4 — events** via the proven ZMQ path (S8).

## API shape (provisional)
`%Tango.DeviceProxy{}` holds the resolved endpoint, object key, and optional
socket. Current constructors are `new/2`, `new_from_ior/2`, and
`new_from_corbaloc/2`; `new/2` supports IORs, corbalocs, and the Database device
via `:tango_host`/`TANGO_HOST`. Current calls are `connect/2`, `close/1`,
`ping/2`, `name/2`, and `state/2`. The future `Tango.Transport` behaviour can
still wrap this plain road once the orber road and richer calls need a shared
boundary. Tango values as Elixir structs (S1). Errors as
`{:error, %Tango.DevFailed{}}` (S6).
