# Tango interop strategy

This project is not trying to become "a new Tango runtime" as its primary goal.
The goal is narrower, more useful, and easier to prove:

> Make Tango IIOP interoperability portable, testable, and language-neutral.

Runtime pieces will exist where they are needed, but they are consumers of the
interop contract. The durable artifact is the contract: the schema, byte rules,
compatibility profiles, corpus, and conformance harness that let independent
implementations prove they can talk to real Tango clients and servers.

## The foundation

The implementation should be based on three authorities, each with a different
role:

| source | role |
|--------|------|
| OMG CORBA specification | generic CDR, GIOP, IIOP, IOR, exception, and service-context rules |
| Tango IDL | Tango types, interfaces, operations, enums, structs, unions, and exceptions |
| cppTango/omniORB behavior | the actual compatibility target for stock Tango clients and servers |

cppTango is the judge, not the codebase we build on. The project should not wrap
cppTango as its main strategy, because that would inherit the C++ object model,
omniORB dependency, build complexity, and runtime assumptions. It would also make
native C, Go, Rust, Elixir, Python, and microcontroller targets secondary citizens.

The right split is:

```text
Tango IDL + CORBA spec + cppTango captures
  -> language-neutral schema and wire contract
  -> generated codecs, clients, and server skeletons
  -> per-language runtimes that prove conformance
```

This respects omniORB's role as the de facto reference emitter for real Tango
IIOP bytes while avoiding a dependency on a full ORB where that is impractical.

## What we are building

The project should be shaped as a Tango Interop Kit:

```text
Tango Interop Kit
  wire contract / corpus
  CDR + GIOP codecs
  Tango IDL-derived types
  compatibility matrix
  client capability
  server capability
  conformance harness
```

The important promise is not "this is a complete Tango runtime." The promise is:

```text
This implementation passes profile X against corpus version Y.
```

That makes incomplete implementations still useful. A small embedded C server can
support a minimal profile; a Go package can support a robust client profile; an
Elixir implementation can support a broader server profile. Each target can be
honest about what it guarantees.

## Language strategy

Use one canonical schema and many backends:

```text
Tango IDL
  -> parser
  -> normalized schema / IR
  -> generated C
  -> generated Go
  -> generated Rust
  -> generated Elixir
  -> generated Python, if desired
  -> generated conformance fixtures
```

Elixir is a good first generator host because this repository already contains
working CDR/GIOP code and tests. The generator should still emit a language-neutral
intermediate representation, such as JSON, so the generator host can change later
without changing the contract.

Generated code should include:

- raw Tango structs, enums, unions, aliases, and exceptions;
- CDR encode/decode functions;
- GIOP 1.0, 1.1, and 1.2 request/reply framing helpers;
- client request and reply stubs;
- server request dispatch and reply skeletons;
- exception codecs for `DevFailed` and `MultiDevFailed`;
- compatibility adapters for versioned Tango operations.

Handwritten per-language code should stay small:

- socket or event-loop integration;
- memory and ownership policy;
- timeout and cancellation behavior;
- logging and diagnostics;
- ergonomic public API.

## Client and server capability

Every target language should be able to implement both sides, but profiles decide
how much is supported.

Client capability means:

```text
connect/import a device
build GIOP requests
encode operation arguments
decode replies and exceptions
expose typed convenience APIs
```

Server capability means:

```text
listen for IIOP TCP connections
parse GIOP requests
decode operation arguments
dispatch to user device code
encode replies and exceptions
advertise IOR/corbaloc where needed
```

The server side should be skeleton-driven rather than runtime-heavy. A generated
C server should let user code implement a small callback table. A generated Rust
server should expose a trait. A generated Go server should expose an interface.
The protocol machinery is generated; the device behavior remains user code.

## GIOP version support

The current Elixir `Tango.GIOP` module intentionally speaks GIOP 1.0. That is a
useful tactical path because the 1.0 request header is simple: object key and
operation are inline, and there is no GIOP 1.2 `TargetAddress` union. Advertising
an IIOP 1.0 profile can also encourage stock ORBs to downgrade to a shape this
implementation already understands.

That is not the final interop target. A real Tango interop kit must support the
GIOP versions seen in the ecosystem:

```text
GIOP 1.0
  Required for lowest-common-denominator interop and small embedded profiles.

GIOP 1.1
  Required because older ORBs and orber interop already exercise it.

GIOP 1.2
  Required because modern omniORB/PyTango/cppTango deployments commonly advertise
  IIOP/GIOP 1.2 and use the 1.2 request shape.
```

The differences are not just the two version bytes in the message header. The
interop layer must model versioned message bodies:

- request header shape changes, especially the GIOP 1.2 `TargetAddress` union;
- response flags and reserved bytes differ across versions;
- reply header layout and body alignment rules must be version-aware;
- fragmentation is part of practical GIOP 1.1/1.2 interop;
- locate requests/replies may appear before normal invocations;
- IOR profile versions influence what a client chooses to send.

The strategy is therefore:

```text
Keep GIOP 1.0 as the minimal/server bootstrap profile.
Capture and decode real cppTango/omniORB GIOP 1.2 traffic.
Make the corpus record GIOP version per exchange.
Generate version-aware request/reply parsers and encoders.
Treat "supports GIOP 1.2 request parsing" as a profile capability.
```

So "GIOP 1.0 works" is a milestone, not a claim of broad Tango compatibility.

## Compatibility profiles

"Works with any Tango client" is too vague to be a testable claim. Real clients
use different operation versions and optional surfaces. The guarantee should be
profile-based.

Example profiles:

```text
Profile A: CDR only
  Primitive, string, sequence, struct, union, enum, exception codecs.

Profile B: Basic client
  ping, info, state, status, command_inout, read_attributes_5,
  write_attributes_4, get_attribute_config_5.

Profile C: Minimal server
  Enough IIOP/GIOP 1.0 server support for selected commands and attributes.

Profile D: Device_5 server
  Device_5 read/write/command/config behavior with all AttributeValue_5 and
  write-side AttributeValue_4 support; GIOP 1.2 request parsing where stock
  clients require it.

Profile E: Jive-compatible server
  Adds admin-device behavior, get_attribute_config_2, polling commands,
  event subscription setup, expected no-op pipe config behavior, locate handling,
  and the GIOP version behavior observed from Jive/PyTango/cppTango clients.

Profile F: Broad compatibility
  Device_2 through Device_7 matrix, history calls, command query variants,
  all DevVar command argument types, all AttributeValue variants, DevFailed,
  MultiDevFailed, events, polling, and database-facing behavior.
```

A language implementation can then state:

```text
C server: passes Profile C for corpus tango-9.x
Go client: passes Profile B for corpus tango-9.x
Elixir server: passes Profile D/E for corpus tango-9.x
```

That is the practical form of an interoperability guarantee.

## Attribute values are core, not optional

Heterogeneous Tango systems depend heavily on the attribute value matrix. The
generator must treat these as first-class compatibility surfaces:

- `AttributeValue_3`, where required by older profiles;
- `AttributeValue_4`;
- `AttributeValue_5`;
- ZMQ event bodies shaped like `AttributeValue_5`;
- write-side `AttributeValue_4`;
- all `AttrValUnion` branches.

The internal model should be canonical, with generated projections:

```text
canonical attribute value
  -> AttributeValue_4 for older reads and writes
  -> AttributeValue_5 for modern reads
  -> ZMQ AttributeValue_5-shaped event body
  -> language-native value API
```

The required `AttrValUnion` branches are:

```text
ATT_BOOL
ATT_SHORT
ATT_LONG
ATT_LONG64
ATT_FLOAT
ATT_DOUBLE
ATT_UCHAR
ATT_USHORT
ATT_ULONG
ATT_ULONG64
ATT_STRING
ATT_STATE
DEVICE_STATE
ATT_ENCODED
ATT_NO_DATA
```

IDL tells us the field layout. The compatibility matrix tells us which operation
uses which versioned shape.

## Conformance is the product

The project should be accepted or rejected by executable evidence:

```text
cppTango client -> generated server
PyTango client -> generated server
Jive operation sequence -> generated server
generated client -> cppTango server
generated client -> generated server in another language
captured corpus -> every implementation
```

The corpus described in `docs/11-wire-contract.md` is therefore not supporting
material. It is the central asset. A new language implementation is not "done"
because its API looks plausible. It is done for a profile when it passes that
profile's corpus and live interop checks.

## Positioning

This should not be presented as a replacement for cppTango. That framing invites
the wrong comparison. cppTango is mature, broad, and operationally proven.

The stronger positioning is:

```text
A language-neutral Tango IIOP interop kit with executable conformance profiles.
```

That is useful even before it is complete. It gives the ecosystem something it
does not currently have in a clean form: a portable, testable definition of what
Tango IIOP compatibility means.
