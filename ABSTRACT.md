# Abstract Summary

This repository explores whether the Tango Controls CORBA stack can be
understood and reimplemented from the wire contract rather than treated as an
opaque dependency on cppTango, omniORB, or Erlang orber.

The central question is whether a BEAM implementation can interoperate with real
Tango systems while honoring the same IDL-defined protocol: GIOP/IIOP for device
calls, CORBA CDR for data, CORBA `Any` for command payloads, the Tango Database
for discovery, and ZMQ for events.

## Terms And Abbreviations

**BEAM**: The Erlang virtual machine, used by Erlang and Elixir.

**CORBA**: Common Object Request Broker Architecture, the distributed object
system Tango uses for synchronous device calls.

**ORB**: Object Request Broker, the CORBA runtime that connects clients and
servers. cppTango commonly uses omniORB; Erlang's historical ORB is orber.

**omniORB**: A C++ CORBA ORB used by cppTango and therefore a key compatibility
target for this work.

**orber**: Erlang's CORBA ORB, removed from mainline OTP but still available in
the standalone `erlang/corba` repository.

**OTP**: Open Telecom Platform, the Erlang/BEAM runtime and standard library
distribution.

**IDL**: Interface Definition Language. Tango's CORBA interfaces and data types
are defined in `tango.idl`.

**GIOP**: General Inter-ORB Protocol, the CORBA message protocol used for
requests and replies.

**IIOP**: Internet Inter-ORB Protocol, GIOP carried over TCP/IP.

**CDR**: Common Data Representation, the binary encoding CORBA uses for values
such as strings, arrays, structs, enums, unions, and `Any`.

**IOR**: Interoperable Object Reference, a string/binary reference that tells a
CORBA client where an object lives and how to address it.

**TypeCode**: CORBA's runtime description of a value type. A CORBA `Any` is
encoded as a TypeCode followed by a value of that type.

**Any**: A CORBA container for dynamically typed command input/output. Tango's
`command_inout` uses `Any` for both argument and result.

**ZMQ**: ZeroMQ, the messaging transport Tango uses for events instead of CORBA.

**cppTango**: The C++ implementation of Tango Controls.

**PyTango**: Python bindings/runtime for Tango, built on the Tango/cppTango
protocol model.

**Tango Database**: A Tango device, usually `sys/database/2`, that maps Tango
device names to exported object references and stores configuration.

**DeviceProxy**: The client-side handle used to talk to a Tango device. In this
repo, `Tango.DeviceProxy` is the Elixir prototype.

## What We Have Proven

Erlang `ic` can compile the current Tango 10.x IDL. Both the CORBA/orber backend
and the plain Erlang backend generate buildable code under OTP 26, keeping both
the dependency-based and CORBA-free roads open.

Erlang `orber` can interoperate with omniORB clients. A C++ omniORB client called
an Erlang/orber server implementing the real Tango `Device` interface, including
`name`, `state`, and `ping`.

The CORBA-free road is now concrete. A pure Elixir GIOP client can connect to a
live cppTango Database, issue requests, parse replies, and decode real Tango CDR
payloads. `Tango.DeviceProxy` can resolve an exported device through
`DbImportDevice`, parse the returned IOR, connect to the device, and invoke
`name`, `state`, `ping`, `DevString`, `DevVoid`, common numeric scalar commands,
and common scalar-array commands.

The CDR layer is being built around reusable protocol concepts rather than
database-specific shortcuts: primitive values, sequences, structs, TypeCodes,
and CORBA `Any`. The working `Any` slice covers `DevVoid`, `DevString`,
`DevBoolean`, `DevShort`, `DevLong`, `DevFloat`, `DevDouble`,
`DevVarStringArray`, `DevVarLongArray`, `DevVarDoubleArray`, `DevVarCharArray`,
`DevVarLongStringArray`, and CDR support for `DevEncoded`.

Tango user exceptions are no longer opaque reply statuses. The client decodes
`Tango::DevFailed` into `%Tango.DevFailed{errors: [%Tango.DevError{}]}`, including
reason, severity, description, and origin from live cppTango replies. The
exception structs also expose a concise headline message for logs and UI.

Attribute reads now work through the modern `Device_5::read_attributes_5` path.
`Tango.DeviceProxy.read_attribute/3` decodes `AttributeValue_5`, `AttrValUnion`,
quality, timestamp, dimensions, and per-attribute errors. Scalar TangoTest
attributes such as `double_scalar`, `long_scalar`, `string_scalar`, and
`boolean_scalar` return plain Elixir values, with `metadata: true` exposing the
full decoded Tango shape.

Attribute writes now work too, through `Device_4::write_attributes_4`.
`Tango.DeviceProxy.write_attribute/4` encodes the `AttributeValue_4` carrier
(`AttrValUnion` + dimensions) from explicit typed values and returns `:ok`, or a
structured exception on rejection. Live TangoTest writes round-trip scalar and
spectrum values, and the batch-write error path decodes into
`%Tango.MultiDevFailed{}` (with the underlying `NamedDevError`/`DevError` list)
from real cppTango replies.

The ZMQ event path is proven end-to-end in both directions. A BEAM publisher can
send Tango-shaped ZMQ frames decoded by a C++/omniORB consumer, and a BEAM
subscriber (chumak SUB) can subscribe through the admin device and receive and
decode real attribute events pushed by a live cppTango device.

## Why This Matters

The work is no longer only asking whether old Erlang CORBA tooling can compile
Tango IDL. It is showing that Tango's runtime behavior can be reproduced from
its public wire semantics.

That matters because the same understanding should transfer to other
implementations, including Rust. Elixir is serving as a fast protocol laboratory:
binary pattern matching, small focused tests, and live interop probes let us
discover the rules. Once the protocol surfaces are mapped, a systems language can
reimplement the same layers with stronger typing and performance.

## Current Shape

The current client path is:

1. Start with a Tango name, IOR, or corbaloc.
2. Use the Tango Database when a name must be resolved.
3. Parse the returned IOR into host, port, version, and object key.
4. Build GIOP requests over raw TCP.
5. Encode/decode arguments and returns with `Tango.CDR`.
6. Represent Tango calls through `Tango.DeviceProxy`.

This has been validated against a live local Tango Database on port `10000` and
an exported `sys/tg_test/1` device.

## Next Steps

The next work should deliberately remove the remaining places where a general
ORB would normally help. Each step should be validated against a live cppTango or
PyTango-compatible device, then captured in a small repeatable test.

### 1. Broaden CORBA `Any`

Current support covers most of the common Tango command carriers:

- numeric scalars: `DevBoolean`, `DevShort`, `DevLong`, `DevFloat`, `DevDouble`,
- string and numeric arrays: `DevVarStringArray`, `DevVarLongArray`,
  `DevVarDoubleArray`,
- byte buffers: `DevVarCharArray`,
- encoded payloads: `DevEncoded`.

Live TangoTest validation now round-trips the scalar and array carriers above.
`DevEncoded` can be marshalled/unmarshalled locally; the local TangoTest device
does not expose a `DevEncoded` command and now reports that as a structured
`DevFailed`. The protocol layer covers `DevEncoded` both as command `Any` and as
the `ATT_ENCODED` branch of `AttrValUnion`.

### 2. Decode `DevFailed`

Tango operations report application errors as typed CORBA user exceptions,
especially `Tango::DevFailed`. This is now implemented for the common
single-device exception path.

Success means a failing command or bad attribute returns structured Elixir data,
for example:

```elixir
{:error, %Tango.DevFailed{errors: [%Tango.DevError{reason: reason}]}}
```

This is important because real clients need meaningful Tango errors, not just
`:user_exception`. `MultiDevFailed` (the batch-write error path) is now decoded
into `%Tango.MultiDevFailed{}` as well. Remaining exception work is richer
system-exception decoding.

### 3. Implement `read_attribute`

Attributes are the center of normal Tango client use. The first implementation
uses `read_attributes_5` with source `DEV` and a minimal C++ client identity,
then decodes timestamp/quality metadata, dimensions, per-attribute errors, and
the `AttrValUnion` value carrier.

Success means:

```elixir
{:ok, value} = Tango.DeviceProxy.read_attribute(dev, "double_scalar")
```

against the live TangoTest device.

This now succeeds for common scalar TangoTest attributes. The write path is also
implemented: `Tango.DeviceProxy.write_attribute/4` over
`Device_4::write_attributes_4`, validated live for scalar and spectrum values.
Remaining attribute work is to broaden live read validation across
spectrum/image attributes, finish any rare `AttrValUnion` variants not yet
exercised by tests, and add `write_read_attributes`.

### 4. Implement `AttrValUnion`

`AttrValUnion` is the largest remaining CDR shape. The decoder now covers the
main scalar, array, state, encoded, and no-data branches, but live validation is
still strongest for the scalar TangoTest paths.

Success means scalar, spectrum, and image attributes can be decoded from real
devices, with quality and dimensions intact.

### 5. Handle Interface Versions And GIOP Edges

The live test device returns a `Device_5` IOR. The proxy now derives
`idl_version` from the IOR `type_id` and dispatches versioned operations:
`read_attributes/3` selects `read_attributes_5` (Device_5+) or
`read_attributes_4` (Device_4). The guiding principle is that Tango announces its
version (IOR type_id, DbImportDevice, subscription reply), so this is a few
dispatch arms over a shared CDR data plane rather than a per-version codec; and
self-describing parsing avoids version branches where possible.

Open items:

- `read_attributes_3`/`_2` and other older ops (deferred until a real older
  device appears),
- GIOP location forwarding,
- system exceptions,
- timeout and reconnect behavior,
- GIOP 1.2 request details beyond the paths already exercised.

### 6. Complete Event Interop

Event interop is now proven end-to-end. `Tango.DeviceProxy.subscribe_event/4`
resolves the admin device, calls `ZmqEventSubscriptionChange`, and returns a live
`%Tango.EventSubscription{}` (event endpoint + topic + alternates) from a real
cppTango server; `poll_attribute/4` (admin `AddObjPolling`) starts the polling
that periodic/change events require. `Tango.Event.receive_one/2` then connects a
chumak SUB to the event endpoint, filters on the topic, and `decode/1` turns the
multipart frames into a `%Tango.Event{}` — reusing `dec_attribute_value_5/3` for
the `ZmqAttributeValue_5` body (after stripping the `0xDEC0DEC0` padding and
re-basing to the offset-8 alignment cppTango uses). Validated live against
`sys/tg_test/1`: a real periodic event decoded into a full `AttributeValue_5`
with value, quality, timestamp, and dimensions.

Remaining event polish:

- heartbeat-channel subscription and liveness tracking,
- streaming delivery (a GenServer/loop) rather than one-shot receive,
- spectrum/image event bodies and unsubscribe.

### 7. Server-Side Replacement (in progress)

With the client data plane solid, the server side has begun on the same plain
GIOP road. `Tango.DeviceServer` (a GenServer) listens for GIOP/IIOP connections,
parses each Request with `Tango.GIOP.parse_request/2`, dispatches to a
`Tango.Device` behaviour module (the `DeviceImpl` analogue), and encodes the
Reply with `encode_reply/3` — reusing the same `Tango.CDR` data plane in reverse.
The first milestone serves the identity operations (`ping`, `name`, `state`,
`status`) and is validated by our own `Tango.DeviceProxy` calling our own
`Tango.DeviceServer` over real sockets (no orber).

IOR generation and Database registration are also done: `Tango.IOR.encode/build`
emit a stringified IOR (IIOP 1.0), and `Tango.DeviceServer.register/2` calls the
live Database (`DbAddDevice` + `DbExportDevice`) so the device resolves by name —
proven end-to-end by registering a pure-Elixir server in the real cppTango DB and
resolving it back through that DB to call it (with `unregister/2` cleanup).

`command_inout` is served too: the `Tango.Device.command_inout/3` callback
receives the decoded `Any`, may mutate device state, and returns a typed result
encoded back as an `Any`, or a `%DevFailed{}` raised as a GIOP user exception.

Remaining server work, in order: `read/write` attributes, live interop with
stock omniORB/PyTango clients (the reverse of Q2 on the plain road; the IOR
advertises IIOP 1.0 to keep GIOP 1.0, with 1.2 request parsing as a fallback),
and event publishing (ZMQ PUB already proven in S8). See
`docs/07-toward-deviceserver.md`.

## Working Criterion

The CORBA-free case becomes strong when a plain implementation can:

1. resolve a device through the Tango Database,
2. call normal commands with typed `Any` input/output,
3. read attributes with `AttrValUnion`,
4. report `DevFailed` accurately,
5. subscribe to events,
6. and do all of this against real cppTango/PyTango deployments without linking
   to omniORB or running orber.
