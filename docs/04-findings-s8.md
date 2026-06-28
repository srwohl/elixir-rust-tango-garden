# S8 — Tango events over ZMQ (discovery + transport PROVEN)

**Date:** 2026-06-27 · **Status:** 🟡→ **transport + CDR proven**; real data body,
subscription, and reverse direction still open.
**Why it matters:** Tango events do **not** use CORBA. This is a second transport
the orber work (Q2) never touches. Resolving it is required before any event API.

## Result (the experiment ran, both risks retired)

A BEAM publisher and a C++/omniORB consumer exchanged a Tango-shaped event:
- **Transport:** Erlang **chumak** (pure-Erlang ZMTP) PUB → **libzmq** SUB —
  ZMTP-level interop works, multipart frames preserved.
- **Framing:** the 3-frame heartbeat-shaped message `[topic, endian=1, CDR]`.
- **CDR byte-compat:** the Erlang side hand-rolled little-endian CDR for
  `ZmqCallInfo`; **real omniORB decoded it** and every field matched
  (`version=1, ctr=42, method_name="ping", oid="ab", call_is_except=false`)
  → `ZMQ EVENT INTEROP OK`.
- **Byte check:** Erlang CDR == omniORB reference (`interop/zmq/cdr_ref`) on every
  meaningful byte; they differ *only* in the 3 alignment-padding bytes (omniORB
  leaves them uninitialized — `d01f47`; we zero-fill — `000000`). The decoder
  skips padding, so this is cosmetic. **orber/Erlang CDR is omniORB-compatible.**

Artifacts: `scripts/build_chumak.escript`, `scripts/zmq_pub.escript`,
`interop/zmq/sub.cpp`, `interop/zmq/cdr_ref.cpp`. chumak builds clean on OTP 26
(27/27 modules, no NIF).

Grounded in cppTango source (`src/server/ZmqEventSupplier.cpp`,
`src/common/zmq_event_marshalling.cpp`, `src/client/ZmqEventConsumer.cpp`) and the
`tango.idl` event structs.

## The wire format (authoritative)

Two ZMQ PUB sockets per server: a **heartbeat** socket and an **event** socket.
Clients use ZMQ SUB and filter by topic (frame 0).

**Event message — 4 frames** (`ZmqEventSupplier.cpp` ~L1551-1573):
| # | frame | contents |
|---|-------|----------|
| 0 | name  | event topic string, also the SUB filter (e.g. `…/attr.idl5_change`) |
| 1 | endian| **1 byte**: `0`=big, `1`=little — byte order of the CDR in frames 2-3 |
| 2 | call  | CDR-marshalled **`ZmqCallInfo`** |
| 3 | data  | CDR-marshalled event body (e.g. `ZmqAttributeValue_4/_5`) |

**Heartbeat message — 3 frames** (~L1031-1034): name · endian · CDR(`ZmqCallInfo`).
No data frame.

**`ZmqCallInfo`** (from IDL): `{ long version; unsigned long ctr; string
method_name; DevVarCharArray oid; boolean call_is_except; }`.
`version = ZMQ_EVENT_PROT_VERSION = 1` (`tango_const.h:125`).

**CDR detail:** the body is standard CORBA CDR; cppTango ships a *custom*
unmarshaller (`ZmqAttrValUnion::operator<<=`) only as a zero-copy optimization —
it reads the same bytes omniORB would. So **orber's `cdr_encode` output should be
byte-compatible** if we marshal against the right typecode. The endian flag in
frame 1 tells the receiver which byte order frames 2-3 use (CDR is
endianness-tagged per-stream, matching GIOP).

## Subscription (connects S8 → S10/S2, bypassed for the transport test)

A client first calls the admin device command **`ZmqEventSubscriptionChange`**
(`DServer_event.cpp:656`), which returns the PUB-socket endpoints + protocol
version; only then does it SUB. For an isolated transport experiment we skip this
and hand the peer a **known endpoint** directly. Full subscription belongs to the
S10 (admin device) work.

## Tooling inventory (all present)

| side | tool | status |
|------|------|--------|
| C++ peer | `libzmq.so` + `zmq.h`/`zmq.hpp` in pixi env, host g++ 13 | ✅ build a faithful Tango-style SUB consumer |
| Erlang  | **chumak** (pure-Erlang ZMQ, no NIF) — vendorable from github | ✅ PUB without native deps |
| Erlang  | orber `cdr_encode`/`cdrlib` + generated `Tango_ZmqCallInfo:tc()` | ✅ CDR-marshal ZmqCallInfo |
| (Python pyzmq absent — using C++ peer, which is closer to cppTango anyway) | | |

## Experiment design (next)

Isolated transport proof, both directions:
1. **Erlang PUB → C++ SUB.** Erlang (chumak) PUB binds an endpoint; builds the
   4-frame event: topic, endian byte, `cdr_encode` of a `ZmqCallInfo`
   (version=1, ctr, method_name, oid, call_is_except=false), and a CDR data body
   (start with a simple `DevVarDoubleArray`/`ZmqAttributeValue` later — first just
   ZmqCallInfo like a heartbeat). C++ libzmq SUB receives, reads endian, CDR-
   decodes `ZmqCallInfo`, asserts fields. → proves BEAM can emit Tango events.
2. **C++ PUB → Erlang SUB.** Mirror, with orber `cdr_decode` on the Erlang side.
   → proves BEAM can consume Tango events.

Success = ZmqCallInfo fields round-trip with matching bytes across BEAM↔C++,
under the documented frame layout. That isolates the two risks (ZMQ transport
interop + CDR byte-compatibility) before wiring it to real attribute data,
subscription, or the admin device.

## Open threads after the transport proof
- Real event **data body** (`ZmqAttributeValue_4/_5`) round-trip (depends on S1).
- **Subscription** handshake via the admin device (S10) so a stock cppTango
  client subscribes to an Erlang server's events.
- Heartbeat cadence + topic-name format exactness for a real client.
- Multicast/`EPGM` transports (Tango supports them; we'll start with TCP).
