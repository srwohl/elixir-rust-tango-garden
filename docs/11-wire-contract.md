# The wire contract — an executable, language-neutral Tango conformance spec

**This document is not about Elixir.** It is about the one artifact from this
whole effort that is *worth keeping when the implementation is thrown away*: a
captured, re-checkable definition of exactly what bytes a Tango client expects on
the wire. The Elixir codecs are a means; **the contract is the end.** We write it
down here as a named deliverable because we will likely port this work to another
language, and the contract — not the code — is what ports.

## The problem, stated precisely

There is no usable standard spec for "the Tango wire." That sounds wrong (CORBA is
a written standard; Tango ships an IDL) so it has to be said carefully. The spec is
**stratified, and the authoritative layer is an implementation, not a document:**

| layer | what it covers | where it's written | usable as a byte-spec? |
|-------|----------------|--------------------|------------------------|
| **CORBA CDR/GIOP** | most byte layout: alignment, framing, encapsulation | OMG spec (prose) | *mostly* — but has implementation-defined corners |
| **Tango IDL** | the schema: fields, order, types, unions, enums | `vendor/tango-idl/tango.idl` (→ `generated/` typecodes) | no — says nothing about bytes |
| **The accreted layer** | object-key conventions, version dispatch (`_3.._7`), polling, **the ZMQ event format (not in CORBA *or* the IDL)** | **only cppTango's source + behavior** | this is where "cppTango *is* the spec" |

The implementation-defined corners of layer 1 (native vs. negotiated endianness,
codeset service contexts, GIOP fragmentation thresholds) and the entirety of
layer 3 exist **nowhere as a document**. For those, "correct" is *operationally
defined* as "the bytes cppTango/omniORB emit, and the bytes a stock PyTango / Jive
/ cppTango client accepts." The reference is an implementation.

One immediate consequence: **GIOP 1.0 support is only a bootstrap milestone.**
The current plain Elixir path uses 1.0 because it is the smallest request/reply
shape, but the contract must capture and replay the versions real Tango clients
and servers use, especially GIOP 1.1 and 1.2. The corpus therefore records the
GIOP/IIOP version per exchange; version-specific request headers, reply headers,
body alignment, locate messages, and fragmentation are part of the contract.

## The thesis: the spec must be executable, or it lies

When the reference for a protocol is an implementation, **a prose re-description of
its bytes is a second, weaker source of truth that drifts the moment the reference
changes.** You would be maintaining a document that is, by construction, less
authoritative than the thing it describes.

The only form of spec that cannot drift from the reference is one that is
**derived from the implementation and continuously re-checkable against it** — an
executable conformance artifact. So the deliverable is not a PDF. It is:

1. a **corpus** of real cppTango wire exchanges, language-neutral on disk;
2. a **harness** that replays the corpus against an implementation and asserts
   byte-equivalence (modulo a small, explicit canonicalization);
3. a set of **independent witnesses** that catch the bugs a single capture can't.

This is the missing spec. Writing these *is* authoring it.

## Why this is the portable artifact (the porting argument)

We will likely re-implement this stack in another language. When we do, almost
nothing in `tango_ex/lib` survives — the CDR encoder, the GenServer topology, the
acceptor, all of it is Elixir-shaped and gets rewritten. What *should* survive,
unchanged, is the contract:

- **The corpus is just bytes + decoded values + metadata.** It has no language. A
  Rust/Go/Zig port validates against the *same files*.
- **The conformance assertions are the port's acceptance test.** "Done" for the
  new implementation means "passes the corpus the Elixir one passes" — the exact
  same gate, no re-derivation of what correct means.
- **The canonicalization rules (below) are protocol facts, not Elixir facts.**
  They transfer verbatim.

So the corpus is the through-line across implementations. Every hour spent
capturing and canonicalizing it is amortized over *all* future ports; every hour
spent hand-writing byte literals in ExUnit is spent once and thrown away. This
reframes the priority: **the corpus is infrastructure, the codecs are tenants.**

Design rule that follows directly: **the corpus format must be language-neutral.**
No ETF, no Elixir terms, no ExUnit-only fixtures. Raw bytes in one file, decoded
"meaning" in JSON beside it, metadata in JSON. Any language can load and assert on
it.

## What the contract is made of (four witnesses, different blind spots)

No single technique is sufficient; each covers what another misses.

| witness | what it pins | the blind spot it has | the blind spot it covers |
|---------|-------------|------------------------|--------------------------|
| **Golden cppTango capture** | exact real bytes for exercised paths | only the paths you captured | the *true* reference, incl. layer-3 + omniORB quirks |
| **orber differential** | structural CDR encoding over random typed values | wrong wherever orber ≠ omniORB | unknown-unknowns: edge cases you never captured |
| **Round-trip invariants** | internal consistency (`encode∘decode = id`, byte-preserving) | says nothing vs. the reference | encode/decode disagreeing about padding/alignment |
| **Decoder fuzzing** | clean failure on malformed input | not a correctness check | robustness / the contained-crash security story |

The two that matter most are the first two, and they are complementary on purpose:
the **capture** catches bugs in paths where orber and omniORB *agree* (so the
differential test would pass a wrong byte); the **differential** test catches bugs
in paths you *never thought to capture* (so the corpus is silent). You want both
because neither alone is complete. The ultimate backstop remains a live client
accepting the bytes.

## Canonicalization — why "byte-for-byte" needs an asterisk

A raw capture is not directly comparable: some fields are legitimately
non-deterministic and must be masked at known offsets before asserting equality.
These are **protocol facts and port verbatim:**

| variable span | why it varies |
|---------------|---------------|
| GIOP `request_id` | monotonic per-connection counter |
| `TimeVal` (attribute reads, event bodies) | wall-clock |
| IOR host / port / object key | address + server-instance identity |
| service contexts (codeset, ORB-vendor tags) | per-connection negotiation |
| embedded PID / UUID (`ClntIdent`) | process identity |

Everything else — field order, alignment padding, length prefixes, union
discriminators, enum integers, endianness — is deterministic, and is exactly what
the contract pins. The conformance assertion is therefore: *bytes are identical
after masking these N known spans.* The mask is small and offset-addressable once
decoded, so a real encoding drift still fails. Two platform facts ride along and
must be recorded with each capture: omniORB emits **native-endian** CDR
(little-endian on x86) and **fragments** large GIOP payloads.

## Corpus format (proposed, language-neutral)

One directory per exchange; three files so any language can consume it:

```
corpus/
  read_attr_double_scalar/
    request.bin        # raw GIOP request bytes, as captured
    reply.bin          # raw GIOP reply bytes, as captured
    meaning.json       # decoded semantic value(s): the %Op/%Reply algebra as JSON
    meta.json          # cppTango version, endianness, mask spans, GIOP version,
                       # client (pytango/cppclient/jive), captured-at, notes
```

`meaning.json` is the bridge to a new implementation: a port encodes *from* it and
must reproduce `reply.bin` (masked); decodes `reply.bin` and must reproduce it. The
`meta.json` mask spans make the canonicalization machine-readable, not folklore.
`meta.json` also records the GIOP major/minor version and IIOP profile version,
because a GIOP 1.0 exchange and a GIOP 1.2 exchange with the same Tango operation
are different wire contracts.

## How to capture (recommended: a recording proxy)

cppTango speaks GIOP over **plain TCP** — the bytes are observable. A small
dev-only **recording proxy** sits between a stock client and a real cppTango
device, tees every frame to disk, and uses our *own* GIOP framer to split the
stream and our decoder to label each capture with its op. It slots behind the
`Tango.Transport` seam as a `{Tcp, Passthrough}` listener. Alternatives —
`tshark` with the GIOP dissector, or omniORB `-ORBtraceLevel` hex dumps — are fine
for spot checks but worse for clean, paired, labeled fixtures. One capture session
against `TangoTest` over the full type × format matrix yields a corpus we replay
forever, decoupling CI from a live CORBA stack.

## Honest limits (so the contract isn't oversold)

- **It is versioned.** A corpus is pinned to a cppTango/IDL version; cppTango's own
  bytes change across protocol versions. Record the version; don't mistake a
  version delta for a bug.
- **It proves conformance, not correctness.** It pins "you match *this*
  implementation," inheriting cppTango's quirks and bugs *as the standard*. For a
  port whose job is to satisfy stock clients, that is the correct target — but it
  is not a statement that the protocol is good.
- **Coverage is only what you capture (for the golden layer).** The differential
  and round-trip witnesses exist precisely to attack the long tail the corpus
  misses.

## The ecosystem angle

The Tango ecosystem itself has no independent conformance suite — everyone tests
against cppTango. A clean-room second implementation *plus* a captured, executable
conformance corpus produces something the ecosystem has never had: a
language-neutral, re-checkable definition of the Tango wire. For this project's
north-star question — *can Tango be re-implemented off CORBA?* — the corpus is both
the proof and the most reusable thing the effort can output. It is the asset that
makes the *next* port (in any language) a tractable, gated exercise instead of
another archaeology dig through cppTango.

## Workstream (slots under the B-ladder as fidelity work)

- **W0 — format + harness skeleton:** lock the on-disk corpus format above; write
  the replay harness (load `request.bin` → dispatch → assert masked-equal to
  `reply.bin`; and decode→re-encode round-trip). Language-neutral format reviewed
  for "could Rust/Go consume this?"
- **W1 — recording proxy:** `{Tcp, Passthrough}` listener that tees + frames +
  labels. Capture the existing `TangoTest` type × format matrix into the corpus.
- **W2 — canonicalization:** implement the mask spans from `meta.json`; make
  `request_id`/`TimeVal`/IOR/service-context/PID masking machine-readable.
- **W3 — orber differential:** property-based test generating random typed values,
  asserting our bytes == orber's over the full matrix (the unknown-unknown net).
- **W4 — round-trip invariants + decoder fuzzing:** `encode∘decode = id`
  (byte-preserving) and clean-failure fuzzing.
- **W5 — port-readiness gate:** declare the corpus the acceptance test for *any*
  implementation; document the "a new port is done when it passes corpus@version"
  rule so the next language starts against a known target.
