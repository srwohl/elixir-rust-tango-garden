# Server author API ergonomics — a full TangoTest rewrite, checked against the real device

Companion to docs/20, which designed `tango-server`'s runtime shape but left one
question open: docs/20 decision 8 (low-level `Device` trait) and decision 13
(high-level `#[tango_server::device]` macro layer) are both *specified*, but
neither had been checked against a real, full-sized device. This doc does
that check by rewriting the actual cppTango `TangoTest` reference device —
not an invented approximation of it — in the proposed Rust API, and comparing
line-for-line against the real C++ and against PyTango. Compiled 2026-07-05.

**Source of truth**: `git clone https://gitlab.com/tango-controls/TangoTest.git`
(shallow clone, current HEAD at time of writing), read directly — not from
memory or from docs/16's earlier summary. This matters: the project's own
prior Elixir port of TangoTest
(`tango_ex/lib/tango/tango_test.ex`, phase 08's MS6) turns out to diverge from
the real device in ways worth flagging before anyone treats it as ground
truth — see "Divergence found" below.

## Revision 1 (same day) — the read/write function shape was missing quality and `is_allowed`

Caught on review, not by new research: the first draft's `read_matrix_attr`
returned a bare `TangoAny`, with nowhere to put per-read `AttrQuality`
(`VALID`/`ALARM`/`WARNING`/`CHANGING`/`INVALID` — a real, client-visible part
of every attribute read, not an optional extra), and `add_attribute` never
took an `is_allowed` hook at all — despite decision 11 itself citing
PyTango's `add_attribute(attr, r_meth, w_meth, is_allo_meth)` as the exact
shape being cross-checked against. A sketch missing two of that signature's
four parts wasn't actually validated against "can this build a full device,"
just against "can this build a device that never sets quality and never gates
access" — a materially weaker claim. Fixed by giving the low-level API a
proper author-facing return type and handler bundle, below, and Finding 1's
code block now uses it. This is what "full device" requires and is the
version worth treating as canonical from here on.

```rust
/// Author-facing read result — lighter than `tango_types::canonical::Attribute`
/// (no wire dims/name; the dispatcher fills those in from the AttrSpec and
/// call context). Mirrors PyTango's own read-method return convention (plain
/// value, or a `(value, quality)`/`(value, timestamp, quality)` tuple).
pub struct AttrValue {
    pub value: TangoAny,
    pub quality: AttrQuality,          // defaults to VALID
    pub timestamp: Option<SystemTime>, // None = dispatcher stamps "now"
}

impl From<TangoAny> for AttrValue {
    fn from(value: TangoAny) -> Self {
        AttrValue { value, quality: AttrQuality::Valid, timestamp: None }
    }
}

pub type ReadFn<D>      = fn(&mut D, &str) -> Result<AttrValue, DevFailed>;
pub type WriteFn<D>     = fn(&mut D, &str, TangoAny) -> Result<(), DevFailed>;
pub type IsAllowedFn<D> = fn(&D, AttReqType) -> bool;   // AttReqType::{Read,Write} — the real per-attribute is_<attr>_allowed hook (docs/20 §Axis2)

/// Bundle, not three positional fn-pointer args — `write`/`is_allowed` are
/// commonly absent (read-only attribute; no gating logic) and Option makes
/// that the typed default rather than a magic sentinel function.
pub struct AttrHandlers<D> {
    pub read: ReadFn<D>,
    pub write: Option<WriteFn<D>>,
    pub is_allowed: Option<IsAllowedFn<D>>,  // None = always allowed (PyTango's own default when `is_allo_meth` is omitted)
}
```

The common case — a plain value, always allowed — stays a one-liner via
`.into()`; quality/gating are opt-in, not required ceremony on every
attribute. This is the shape Finding 1 now uses.

## Revision 2 (same day) — the event API had no push half at all

Caught the same way: this doc's own Finding 3 first described
`long_scalar_ts_past`/`_future` as "ordinary macro attributes" without
checking how their timestamps actually get set. They don't come from any
poll tick — they're pushed manually, on a non-polled attribute, a whole
authoring path (and a whole missing crate module, `tango-zmq-events`'
supplier side) this doc and docs/20 never designed. See Finding 4 below and
docs/20's new decision 14 for the fix; not repeated here to avoid two
sources of truth for the same design.

## What the real device actually is

| | Real cppTango `TangoTest` | Prior Elixir port |
|---|---|---|
| Attributes | **70**, verified by grep (`new .*Attrib()` in `TangoTestClass.cpp`) | 46 (invented rectangular matrix) |
| Commands | **27**, verified (`command_factory`) | fewer, generic `echo/2` dispatch |
| Pipes | 2 (`generic_blob_rw`, `string_long_short_ro`) | none |
| Attribute matrix shape | **irregular** — not a clean type×format×access cross-product | fully rectangular (4 variants × 11 types + 2 special) |
| Includes `DevEncoded`? | No | Yes (invented) |
| Includes `DevVarBooleanArray` command? | No | Yes (invented) |

**Divergence found**: the Elixir port was built from a spec description, not
this source. It's a reasonable device in its own right, but it is not a
faithful TangoTest port, and its clean 4×11+2 rectangular shape actually
undersells how *irregular* the real device is — which turns out to be the
single most important fact for the API-ergonomics question below.

## The real attribute matrix, verified by type

Grep-counted from `TangoTestClass.cpp`. Each type gets a **different subset**
of {scalar, scalar_ro, scalar_w, scalar_rww, spectrum, spectrum_ro, image,
image_ro} — `short` gets the full 8-variant treatment (the "exemplar" type);
most others get only 5 (scalar/spectrum/spectrum_ro/image/image_ro, no
w/rww/ro-scalar); the three 64-bit-ish types (`long64`, `ulong`, `ulong64`)
get only 3 (scalar, spectrum_ro, image_ro — **no plain read-write
spectrum/image at all**); `enum` gets 6; `long` gets 9 (the 7-variant set
plus two extra timestamp-testing variants found nowhere else,
`long_scalar_ts_past`/`_future`):

| Type | Variants | Count |
|---|---|---|
| `short` | scalar, scalar_ro, scalar_w, scalar_rww, spectrum, spectrum_ro, image, image_ro | 8 |
| `long` | scalar, scalar_w, scalar_rww, spectrum, spectrum_ro, image, image_ro, scalar_ts_past, scalar_ts_future | 9 |
| `double` | scalar, scalar_w, scalar_rww, spectrum, spectrum_ro, image, image_ro | 7 |
| `enum` | scalar, scalar_ro, spectrum, spectrum_ro, image, image_ro | 6 |
| `float`, `boolean`, `string`, `uchar`, `ushort` | scalar, spectrum, spectrum_ro, image, image_ro | 5 each (25) |
| `long64`, `ulong`, `ulong64` | scalar, spectrum_ro, image_ro | 3 each (9) |
| special: `ampli`, `echo_mode`, `freq`, `no_value`, `throw_exception`, `wave` | one-off, not part of any type family | 6 |

`8+9+7+6+25+9+6 = 70`, matching the grep count exactly. This asymmetry
looks like organic accretion (types added over years, not a spec anyone
designed rectangularly) — which is realistic and exactly the shape a real
scanning/discovery device (docs/20 decision 11's own justification: "a
hardware-scanning device discovering its channels") would produce too.

## Finding 1 — the attribute matrix is a *dynamic-registration* problem, not a *static-macro* problem

Real cppTango's read/write bodies are genuinely one hand-written method pair
per attribute (confirmed, not templated in C++ — see below for why), e.g.
(`TangoTest.cpp`):

```cpp
void TangoTest::read_short_scalar(Tango::Attribute &attr) {
    if (*attr_echo_mode_read) { attr.set_value(&attr_short_scalar_write); }
    else { attr.set_value(attr_short_scalar_read); }
}
void TangoTest::write_short_scalar(Tango::WAttribute &attr) {
    Tango::DevShort w_val; attr.get_write_value(w_val);
    attr_short_scalar_write = w_val;
}
```

This pair is repeated, once per attribute, 70 times, plus a matching
`attribute_factory()` registration block (~1650 hand-written lines) and
matching `init_device()`/`delete_device()` alloc/free pairs.

**Why C++ can't collapse this**: Pogo's codegen model makes each attribute
its own `Tango::Attr` subclass (`shortAttrib`, `double_scalar_rwwAttrib`, …)
because `read()`/`write()` are virtual overrides tied 1:1 to a distinct
class — there is no way to hand one generic function a name and a type tag
and have it stand in for 70 different vtable slots. Interestingly, cppTango's
*own* author reached for a C++ template exactly where C++ makes that
possible — `generate_image<T>`/`randomize<T>` are real templates used for
the background data-regeneration logic — but the registration/dispatch layer
itself is architecturally stuck being fully repetitive. TangoTest even ships
an empty, unused `add_dynamic_commands()` stub (Pogo generates one by
convention) — the real author had an escape hatch available and didn't reach
for it, arguably a missed opportunity.

**Rust does not have this constraint.** Decision 11's `add_attribute(name,
spec, handlers)` (handler bundle per the Revision above) takes plain function
pointers/closures, not a distinct type per attribute — so the entire
70-attribute matrix, irregular shape included, is one data table plus two
generic functions:

```rust
const NUMERIC_MATRIX: &[(&str, DataType, &[Variant])] = &[
    ("short",   DataType::DevShort,   &[Scalar, ScalarRo, ScalarW, ScalarRww, Spectrum, SpectrumRo, Image, ImageRo]),
    ("long",    DataType::DevLong,    &[Scalar, ScalarW, ScalarRww, Spectrum, SpectrumRo, Image, ImageRo]),
    ("double",  DataType::DevDouble,  &[Scalar, ScalarW, ScalarRww, Spectrum, SpectrumRo, Image, ImageRo]),
    ("enum",    DataType::DevEnum,    &[Scalar, ScalarRo, Spectrum, SpectrumRo, Image, ImageRo]),
    ("float",   DataType::DevFloat,   &FULL_RO_ONLY),  // shared slice: [Scalar, Spectrum, SpectrumRo, Image, ImageRo]
    ("boolean", DataType::DevBoolean, &FULL_RO_ONLY),
    ("string",  DataType::DevString,  &FULL_RO_ONLY),
    ("uchar",   DataType::DevUChar,   &FULL_RO_ONLY),
    ("ushort",  DataType::DevUShort,  &FULL_RO_ONLY),
    ("long64",  DataType::DevLong64,  &SCALAR_RO_ARRAYS_ONLY),  // [Scalar, SpectrumRo, ImageRo]
    ("ulong",   DataType::DevULong,   &SCALAR_RO_ARRAYS_ONLY),
    ("ulong64", DataType::DevULong64, &SCALAR_RO_ARRAYS_ONLY),
];

impl Device for TangoTest {
    fn init_device(&mut self) -> Result<(), DevFailed> {
        for &(base, dtype, variants) in NUMERIC_MATRIX {
            for &variant in variants {
                let name = variant.attr_name(base);           // "short_scalar", "double_image_ro", ...
                self.add_attribute(
                    &name,
                    AttrSpec { dtype, format: variant.format(), access: variant.access(), ..Default::default() },
                    AttrHandlers {
                        read: read_matrix_attr,           // ONE function, all 64 numeric-family attributes
                        write: variant.write_fn(),         // Some(write_matrix_attr) for RW/W/RWW, None for _ro
                        is_allowed: None,                  // real TangoTest's is_<attr>_allowed stubs all `return true`
                    },
                )?;
                self.matrix.insert(name, variant.default_value(dtype));
            }
        }
        // the 6 true one-offs get their own small closures — see Finding 3
        self.add_special_attributes()?;
        Ok(())
    }
}

fn read_matrix_attr(dev: &mut TangoTest, name: &str) -> Result<AttrValue, DevFailed> {
    Ok((if dev.echo_mode { dev.pending_write(name) } else { dev.matrix[name].clone() }).into())
}
fn write_matrix_attr(dev: &mut TangoTest, name: &str, v: TangoAny) -> Result<(), DevFailed> {
    dev.matrix.insert(name.to_string(), v);
    Ok(())
}
```

`variant.write_fn()` returns `Some(write_matrix_attr)` for the RW/`_w`/`_rww`
variants and `None` for the `_ro` ones — still the *same* shared function
pointer wrapped in `Option`, not a second function; the irregular per-type
access pattern (§ above) is data, handled by `variant`, never by branching in
`write_matrix_attr` itself. That's the entire 64-attribute numeric family:
~30 lines of data plus two ~3-line functions, versus cppTango's ~1650-line
factory and ~140 hand-written read/write methods (70 attributes × 2, minus
read-only attributes' missing write halves).

**PyTango ties Rust here, not C++**: PyTango's own dynamic API
(`self.add_attribute(attr, r_meth, w_meth, is_allo_meth)`, the same shape
docs/20 decision 11 was cross-checked against) lets a Python author do the
identical loop with `functools.partial` or a shared bound method — Python's
lack of a vtable-per-class constraint means it never had cppTango's problem
in the first place. **The static macro layer (decision 13) is not the right
tool for this device** — annotating 70 methods with `#[attribute(...)]`
would just be prettier C++, not a real ergonomics win. This is worth stating
explicitly in docs/20 rather than leaving decision 11 vs. decision 13 as an
implicit judgment call for authors to rediscover themselves.

## Finding 2 — the canonical `TangoAny` facade already collapses 23 of 27 commands, before any new code is written

Verified command inventory (`command_factory`, `TangoTestClass.cpp`), 27
total:

- **10 scalar echoes**: `DevBoolean, DevDouble, DevFloat, DevLong, DevLong64, DevShort, DevString, DevULong, DevULong64, DevUShort` — each `IN=OUT=<type>`, body is `return argin;`.
- **10 array echoes**: `DevVarCharArray, DevVarDoubleArray, DevVarFloatArray, DevVarLong64Array, DevVarLongArray, DevVarShortArray, DevVarStringArray, DevVarULong64Array, DevVarULongArray, DevVarUShortArray` — same shape, manual `for` loop copying each element in C++ (`TangoTest.cpp:~4000`, `dev_var_long_array`) because CORBA sequences aren't trivially copyable.
- **2 struct echoes**: `DevVarLongStringArray`, `DevVarDoubleStringArray` — non-trivial in C++ specifically because of manual ownership: (`TangoTest.cpp:4021-4055`, verified directly)
  ```cpp
  argout->lvalue = argin->lvalue;
  argout->svalue.length(argin->svalue.length());
  for (unsigned int i = 0; i < argin->svalue.length(); i++) {
      argout->svalue[i] = CORBA::string_dup(argin->svalue[i]);
  }
  ```
- **5 genuinely special**: `DevVoid` (no-op), `SwitchStates`, `DumpExecutionState`, `CrashFromDevelopperThread`, `CrashFromOmniThread`.

In our architecture, all **22** echo commands (10 scalar + 10 array + 2
struct) are the *same* Rust code, because `tango-server-api`'s already-built
canonical facade (docs/17, not new work) unifies every wire type under one
`TangoAny` enum with real ownership (`Vec<String>`, not a CORBA sequence
needing `string_dup`):

```rust
fn command_inout(&mut self, cmd: &str, argin: TangoAny) -> Result<TangoAny, DevFailed> {
    if ECHO_COMMANDS.contains(&cmd) { return Ok(argin); }   // all 22, one line
    match cmd {
        "SwitchStates" => { self.switch_states(); Ok(TangoAny::DevVoid) }
        "DumpExecutionState" => { self.dump_execution_state(); Ok(TangoAny::DevVoid) }
        "CrashFromDevelopperThread" | "CrashFromOmniThread" => self.crash(cmd),
        "DevVoid" => Ok(TangoAny::DevVoid),
        _ => Err(api_command_not_found(cmd)),
    }
}
```

This particular win predates docs/20 entirely — it was banked by docs/17's
facade design before the author-API question was ever asked — but TangoTest
is the first case that shows *how much* it's worth: 22 hand-written C++
methods (one of them needing manual CORBA memory-management ceremony) become
one array-membership check.

## Finding 3 — the genuinely special cases are exactly where the low-level surface earns its keep

Six attributes and 5 commands are not part of the numeric matrix and
shouldn't pretend to be:

- `echo_mode` (boolean) — toggles whether every matrix-attribute read
  returns its last-written value instead of its "real" value. This is
  already handled inside `read_matrix_attr` above (`if dev.echo_mode { ... }`)
  — a plain `if`, no framework hook needed.
- `no_value` — always throws `API_AttrValueNotSet`; `throw_exception` —
  always throws on read. Registered individually with a dedicated closure
  returning `Err(...)`, not through the matrix loop.
- `ampli`, `freq`, `wave` — background-data-generator-fed attributes (the
  real device's `read_attr_hardware`/`gen_data` regenerates them on a
  timer); these are ordinary `#[attribute]`-macro attributes reading from a
  field the polling/hardware hook updates — decision 13's macro layer is the
  *right* tool for these, individually-named, semantically distinct
  attributes.
- `long_scalar_ts_past`/`_future` — **not** ordinary polled attributes as
  first drafted here; verified (`TangoTestClass.cpp:1555,1579`) they're
  registered `set_change_event(true, false)` and marked Not Polled, and
  `gen_data()` (`TangoTest.cpp:~4470`) calls
  `push_change_event(name, value, a_deliberately_skewed_timestamp,
  ATTR_VALID)` directly — a manual-push pair proving a client-visible
  timestamp the author sets by hand, impossible via automatic poll-tick
  detection. This surfaced a real gap in docs/20 itself (no author-facing
  push API existed at all) — now decision 14, see Finding 4.
- `SwitchStates` (verified body, `TangoTest.cpp:4304-4312`):
  ```cpp
  if (get_state() == Tango::RUNNING) { set_state(Tango::FAULT); }
  else { set_state(Tango::RUNNING); }
  ```
  In our high-level macro layer this is exactly a normal `#[command]`
  method — the macro only lifts *declarative metadata* (name, in/out type),
  never the body:
  ```rust
  #[command]
  fn switch_states(&mut self) {
      self.state = if self.state == DevState::Running { DevState::Fault } else { DevState::Running };
  }
  ```
- `CrashFromDevelopperThread`/`CrashFromOmniThread`/`DumpExecutionState` —
  `EXPERT`-level diagnostic commands, real cppTango gates their actual body
  behind an `ENABLE_CRASH_REPORT` compile flag and just logs an error
  otherwise (`TangoTest.cpp:4283-4290`, verified) — the macro-level
  equivalent is `#[command(access_level = "Expert")]`, body identical in
  shape to `SwitchStates` above.

The takeaway: a real device is not "all-static" or "all-dynamic" — TangoTest
needs **both** decision 11 (the 64-attribute numeric matrix) and decision 13
(the 6 special attributes + 5 non-echo commands) on the *same*
`DeviceActor`, simultaneously. That combination wasn't explicitly validated
in docs/20 and is the main thing this exercise proves works.

## Finding 4 — the event API has a push half this doc's first draft omitted entirely

Every event this doc and docs/20 designed until now is library-computed from
a poll tick (decision 5). TangoTest disproves that this is the whole story:
`long_scalar_ts_past`/`_future` (Finding 3, corrected) are explicitly **Not
Polled** and pushed manually — real cppTango attributes can be
poll-driven, push-driven, or (rarer) both, and a device server needs all
three, not just the poll-driven one this doc originally covered.

Two gaps this caught, both fixed in docs/20 (new decision 14, decision 2
amended) rather than here, since they're runtime design, not authoring
ergonomics:

1. **No author-facing push API existed** — `push_change_event`/
   `push_archive_event`/`push_event`/`push_data_ready_event`/
   `push_pipe_event` were never designed. Fixed via an `EventPusher` handle
   (mirrors the existing `DeviceHandle` shape from Axis 3, not a `&mut self`
   method — pushing bypasses the device's serialization-group mailbox
   entirely, matching cppTango's own `push_change_event` not taking the
   device monitor) plus `AttrSpec` gaining `change_event`/`archive_event:
   EventPushMode` and `polled: bool`.
2. **The assumed supplier crate doesn't exist** — docs/20's Axis 1 table
   said `tango-server` depends on "`tango-zmq-events` (supplier side)";
   checked against the actual crate, that crate is consumer/decode-only
   today (`wire.rs` has no encode functions, `consumer.rs` is SUB-side
   only). Real new work, not a wrap — corrected in docs/20's crate table
   and task S8.

For the TangoTest rewrite specifically, the two ts-testing attributes become:

```rust
self.add_attribute(
    "long_scalar_ts_past",
    AttrSpec { dtype: DataType::DevLong, format: Format::Scalar, access: Access::ReadWrite,
               change_event: EventPushMode::Manual, polled: false, ..Default::default() },
    AttrHandlers { read: read_matrix_attr, write: Some(write_matrix_attr), is_allowed: None },
)?;
// in gen_data() (or wherever TangoTest's own background regeneration lives):
let skewed = SystemTime::now() - Duration::from_secs(evt_time_offset);
self.events.push_change_event("long_scalar_ts_past", AttrValue { value, quality: AttrQuality::Valid, timestamp: Some(skewed) });
```

One ergonomic honesty note against the "comfortable like Python" bar:
PyTango calls this as `self.push_change_event(...)` directly, no separate
handle — CPython's GIL and single-threaded device model make `self` always
safely callable. Ours is `self.events.push_change_event(...)`, one extra
field hop — a real, small cost of the actor-per-device model (decision 3),
not hidden.

One more real pattern TangoTest exercises: `gen_data()` regenerates **many**
attributes' values in one tick (Finding 1's whole numeric matrix, not just
the two ts-testing ones). If several of those were configured for manual
push rather than polling, the author shouldn't need one
`push_change_event` call site per attribute — docs/20's decision 14 gained
a batch convenience for exactly this:

```rust
let points: Vec<(&str, AttrValue)> = self.matrix.iter()
    .filter(|(name, _)| self.manual_push_attrs.contains(*name))
    .map(|(name, v)| (name.as_str(), v.clone().into()))
    .collect();
self.events.push_change_events(&points);   // one call, N discrete wire events — not one "batch event"
```

Worth restating plainly since it's easy to over-read: this is one Rust call
site sending N ordinary Tango events, not a new wire event carrying an
array of timestamps — stock Tango has no such carrier, and a subscribed
client receives exactly what N individual `push_change_event` calls would
have produced. Genuine batched *delivery to a UI* (many points arriving
together for one chart render) already exists a layer up, in
`tango-webview`'s `EventHub` (`event_batch_frame`) — a different, already-
solved problem, not something `tango-server`'s own event API needs to
solve again.

## Finding 5 — subscription is validated, not free, and there's no hidden "send current value" step

Checked directly against vendored cppTango source rather than assumed:
`DServer::event_subscription` (the function every `ZmqEventSubscriptionChange`
call runs through, admin.rs's territory) throws `API_AttributePollingNotStarted`
if a client tries to subscribe to change/archive/alarm events on an
attribute that isn't already polled *and* isn't configured for manual push
— TangoTest's own `long_scalar_ts_past`/`_future` (Finding 4, `polled:
false` + `change_event: Manual`) are exactly the case this rule exempts;
any of the 64 numeric-matrix attributes, left at their compiled `polled:
false` default (Finding 7) with no DB override, would correctly be
*refused* a change-event subscription until an admin turns polling on via
`polled_attr` — a real, client-visible failure mode this doc hadn't
accounted for. Separately: that function's body is pure validation and
bookkeeping — no read, no push. A client wanting TangoTest's current
`short_scalar` value for a form reads it once, ordinarily, before
subscribing; nothing about subscribing itself delivers a value. This
matches, rather than changes, docs/22's independently-designed
`AttributeInfo.current`/`Subscription.attributeEvents` split.

## Finding 6 — contrast case: a "normal" device is where decision 13 is squarely the right tool

TangoTest alone never really exercises the macro layer's actual target use
case, since almost everything on it is either matrix-generated or a one-off.
For contrast, a typical instrument device (cppTango's own tutorial example
shape — current/voltage, on/off) under decision 13:

```rust
#[tango_server::device]
impl PowerSupply {
    #[attribute(access = "read", unit = "A", min_value = "0.0")]
    fn current(&self) -> f64 { self.hw.read_current() }

    #[attribute(access = "read_write", unit = "V")]
    fn voltage(&self) -> f64 { self.voltage_setpoint }
    fn set_voltage(&mut self, v: f64) -> Result<(), DevFailed> { self.hw.set_voltage(v) }

    #[command]
    fn on(&mut self) -> Result<(), DevFailed> { self.hw.power_on(); self.set_state(DevState::On); Ok(()) }
}
```

This is line-for-line comparable to PyTango HLAPI's `@attribute`/`@command`
shape (the bar decision 13 was explicitly designed against) — and shorter
than the cppTango tutorial's equivalent hand-rolled `DeviceClass`
registration. **This is the case decision 13 was built for; TangoTest is not
that case**, and the doc should say so rather than let one example imply the
macro layer is TangoTest-shaped.

## Finding 7 — attribute/event/polling config is Database-sourced, not author-hardcoded

Checked exhaustively this time rather than sampling: **all 70 attributes**
in real TangoTest's `attribute_factory()` are commented "Not Polled" — not
just the two manual-push timestamp attributes Finding 4 covers. In any real
deployment, polling for this device is turned on administratively, through
the Database's `polled_attr` device property, never through the compiled
source. The same is true for event criteria (`abs_change`/`rel_change`/
`event_period`/`archive_period`) and alarm thresholds more generally:
`UserDefaultAttrProp` (what `attribute_factory()` sets) is only the
fallback cppTango uses when the Database has nothing configured — a
class-level or device-level DB property silently wins whenever present.

This means the `AttrSpec { dtype, format, access, ..Default::default() }`
literal used throughout Findings 1 and 4 above is correct as far as it
goes, but incomplete on its own: it's a **compiled-in default**, not the
final configuration. `tango-server`'s registration path needs to overlay it
with whatever the Database has, class-level then device-level (docs/20
decision 15) — and conveniently, the client-side half of that already
exists in this project: `tango-client::db::Database::
get_class_attribute_property`/`get_device_attribute_property` (and their
`put_*`/`delete_*` counterparts) are already built and tested, with
`polled_attr` literally used as the module's own worked example
(`tango-client/src/db.rs`). Rewriting TangoTest with this in mind doesn't
change the matrix-registration code in Finding 1 at all — it changes what
`tango-server` does *after* `init_device` returns, at startup, before the
device goes live. No new client-side capability is missing; the gap is
entirely on `tango-server`'s side (wiring the existing DB client into
attribute registration), which is exactly what docs/20 decision 15 now
specifies.

## Ceremony comparison (whole-device totals)

| | Real cppTango | PyTango-equivalent (dynamic API) | Our Rust (decision 11 matrix + decision 13 special cases) |
|---|---|---|---|
| Attribute factory / registration | ~1650 hand lines | ~40-line loop | ~30 lines of data + 2 generic fns (~10 lines) |
| Attribute read/write bodies | ~140 hand methods across 170KB `TangoTest.cpp` | 2 shared methods | 2 shared functions (same ones used for registration) |
| Commands | 27 hand methods, 2 needing manual CORBA copy ceremony | ~27, but echoes trivially loop-registerable too | 1-line array check (22 commands) + 5 explicit |
| Special attributes/commands | folded into the same repetitive style as everything else | individually written, same as ours | individually written via decision 13 macros |
| Manual event push (2 attributes) | `set_change_event(true,false)` + 2 `push_change_event` calls in `gen_data()` | `self.push_change_event(...)`, no separate handle | `self.events.push_change_event(...)` via `EventPusher` (decision 14) — one extra field hop |
| Total authored logic, rough order of magnitude | several thousand lines | a few hundred lines | **under 150 lines** |

## Verdict against the three-way bar

- **Net positive vs. C++**: not close — cppTango's repetition is structural
  (vtable-per-attribute), not stylistic; Rust's function-pointer-based
  dynamic registration (already decided, decision 11) removes the entire
  class of boilerplate C++ cannot escape even with templates.
- **As comfortable as PyTango**: yes, for both halves — decision 11's
  dynamic API is shape-identical to PyTango's own `add_attribute`, and
  decision 13's macro syntax reads the same as PyTango HLAPI's decorators
  (Finding 6). Neither language beats the other on TangoTest specifically,
  because Python never had C++'s constraint either.
- **Low-level when you need it**: confirmed, and more precisely scoped than
  docs/20 stated — "low-level" isn't one fallback tier, it's decision 11
  (dynamic/generated attribute sets) *and* decision 13 (named, semantically
  distinct attributes/commands) used together on one device, chosen per
  attribute/command rather than per device.
- **Push events, not just polled ones**: confirmed workable (Finding 4), but
  this bar wasn't met on the first pass of either doc — the push half of the
  event API was entirely undesigned until this exercise found it, and cost
  docs/20 a new decision (14) plus a correction to what `tango-zmq-events`
  actually contains today.
- **Config comes from the Database, not the device author**: also not met
  on the first two passes (Finding 7) — `AttrSpec`'s fields read as final
  values until checked against real TangoTest, where all 70 attributes are
  "Not Polled" in source and any real deployment configures polling/events/
  alarms administratively. Fixed as decision 15; the good news is the
  client-side DB property API this needs already exists and is already
  tested in this project (`tango-client::db::Database`), so this was a
  `tango-server`-side wiring gap, not missing capability.
- **Subscription is a validated operation, and "last value" was never the
  event channel's job**: verified against real cppTango source rather than
  assumed (Finding 5) — subscribing throws `API_AttributePollingNotStarted`/
  `API_EventPropertiesNotSet` against decision 14/15's own state, and there
  is no synthetic push-on-subscribe anywhere in cppTango to replicate. This
  one cuts the other way from the rest of this list: it confirms docs/22's
  independently-designed `AttributeInfo.current`/`Subscription` split was
  already right, rather than exposing a missing mechanism.

## Recommendation

Decisions 8, 11, and 13's core mechanisms needed no changes — this doc is
the first concrete proof they're jointly sufficient for the dispatch/
attribute/command surface. Decision 4 needed a reinterpretation, not a
rewrite: its `AttrSpec` output is a compiled-in default, not final
configuration (decision 15). **Four new decisions were needed**: docs/20
decision 14 (author-facing `EventPusher` handle + `AttrSpec`'s
`change_event`/`archive_event`/`polled` fields, later gaining a
`push_change_events` batch convenience), decision 15 (DB property overlay,
class-then-device, over those same fields), decision 16 (subscription
validated against 14/15's state, no synthetic push exists), and decision 17
(historical reads are explicitly out of scope for `tango-server`, answered
by `tango-pump`/docs/22 instead) — plus corrections to decision 2 (now
amended three times: forwarded attributes, event publishing, and
DB-sourced config each independently require the `tokio` feature) and the
Axis 1 crate table (the event-supplier side of `tango-zmq-events` doesn't
exist yet — real new scope for task S8, not "thin glue over something
already built"). Five follow-ups worth doing when the task ladder reaches
them:

1. Add a short guidance note to docs/20 near decision 11/13 (not a new
   numbered decision, just author-facing documentation): *combinatorial or
   runtime-discovered attribute/command sets use decision 11's dynamic API
   with a shared handler function; fixed, individually-meaningful
   attributes/commands use decision 13's macros — real devices mix both.*
2. Task S12 (dynamic attribute API, docs/20's task ladder) should use
   TangoTest itself as its proof device rather than a toy example — it's
   the one device in this project's orbit that actually stress-tests the
   irregular-matrix case, and doing so before S15/S16 (macros) exist keeps
   the two layers honestly decoupled in the build order, not just on paper.
3. Before implementing task S8, check real cppTango source for whether a
   manually-pushed value also updates the per-device poll-cache `watch`
   (so a following `DevSource::CACHE` read reflects it) — flagged as
   unverified in decision 14, and TangoTest's own `long_scalar_ts_past`/
   `_future` (Not Polled, so the cache question is only reachable via a
   push) is the natural fixture to answer it against, live.
4. Task S2's DB-overlay proof (decision 15) should use TangoTest too, and
   should specifically prove the precedence, not just that overlay happens
   at all: set a class-level `polled_attr`/alarm-threshold property, then a
   conflicting device-level one, and confirm the device-level value wins —
   the one-directional case (just "DB beats compiled default") wouldn't
   catch a reversed-precedence bug the way a two-source conflict would.
5. Task S6 (`admin.rs`) should include decision 16's two validation checks
   in its exit criterion, not just the command table — proving
   `ZmqEventSubscriptionChange` actually throws `API_AttributePollingNotStarted`
   for one of the 64 not-yet-DB-enabled matrix attributes, and succeeds for
   `long_scalar_ts_past` (manual push, exempted), is a real behavioral
   proof the "corrected full command table" language alone doesn't cover.
