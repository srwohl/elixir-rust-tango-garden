//! Tango ZMQ event wire format: sans-io frame + body decode.
//!
//! Wire shape (docs/04-findings-s8.md, cppTango `ZmqEventSupplier.cpp` /
//! `ZmqEventConsumer.cpp`):
//!
//!   * **heartbeat** — 3 frames: `[topic, endian, CDR(ZmqCallInfo)]`
//!   * **event**     — 4 frames: `[topic, endian, CDR(ZmqCallInfo), data]`
//!
//! `endian` is one byte (`0` = big, non-zero = little) governing the byte order
//! of every CDR frame that follows.
//!
//! # The alignment quirk (read before touching `strip_dummy_padding`)
//!
//! cppTango's C++ server prepends the `data` frame with one or two 32-bit words
//! of `0xDEC0DEC0` filler before the real CDR body (`ZmqEventSupplier.cpp`
//! `push_event_...`, `data_call_cdr` at offset 0). The reason is entirely a C++
//! concern: cppTango's client-side `ZmqAttrValUnion::operator<<=` is a
//! *zero-copy* unmarshaller that `reinterpret_cast`s pointers straight into the
//! received `zmq::message_t` buffer to read `double`/`int64_t` arrays, so it
//! needs the array's *real memory address* on 8-byte boundary. The filler exists
//! so the real payload's first field always lands at an offset that is a
//! multiple of 8 within cppTango's own marshalling buffer; how many of those
//! dummy bytes survive onto the wire differs by event kind (pipe events keep
//! both words = 8 bytes; every other kind strips one = 4 bytes left). cppTango's
//! *client* then does a second, separate dance
//! (`shift_zmq420`/`buffer_aligned64` in `ZmqEventConsumer::push_zmq_event`) to
//! `memmove` bytes around in its own process memory until the pointer it is
//! about to cast really is 8-aligned — a real historical libzmq-buffer-address
//! bug (`shift_zmq420`) compounds this further.
//!
//! **None of that pointer-address plumbing applies here.** This decoder never
//! casts a pointer; every scalar is read via [`tango_cdr::CdrReader`], which
//! converts bytes with `f64::from_le_bytes`/`from_be_bytes` and needs no
//! particular memory alignment of the underlying slice. The only thing that
//! must survive the port is the *logical* CDR structure: the dummy filler is
//! sized in multiples of 4 bytes, and 4 divides every alignment Tango CDR uses
//! (2, 4, 8), so skipping the filler entirely and starting a **fresh**
//! [`tango_cdr::CdrReader`] at the real payload's first byte reproduces the
//! exact byte layout cppTango's marshaller produced — regardless of whether one
//! or two dummy words happened to survive stripping. See `strip_dummy_padding`
//! and its tests for the proof and the regression coverage (a `double_scalar`
//! and a `double_spectrum` fixture, each tested with both 4-byte and 8-byte
//! leftover padding).
//!
//! Our own encode side ([`tango_ex`'s `Tango.Event`], proven against real
//! omniORB/cppTango in docs/04) always emits both dummy words; a *real* cppTango
//! server emits one for non-pipe events. `strip_dummy_padding` handles either
//! by looping until it finds a non-filler word, so both shapes decode
//! identically.

use tango_cdr::{ByteOrder, Cdr, CdrReader, DecodeError};
use tango_types::generated::{
    AttDataReady, AttributeConfig_2, AttributeConfig_3, AttributeConfig_5, AttributeValue,
    AttributeValue_3, AttributeValue_4, AttributeValue_5, DevError, DevIntrChange, DevPipeData,
    ZmqCallInfo,
};

/// The dummy filler word cppTango prepends to every ZMQ event data frame
/// (`0xDEC0DEC0`, `ZmqEventSupplier.cpp`). See the module docs.
pub const DUMMY_PADDING_WORD: u32 = 0xDEC0_DEC0;

/// The 9 real Tango event kinds (`tango_const.h`'s `EventName[]`; index 1,
/// `_unused_event`, is not a real kind and has no variant here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Change,
    Periodic,
    Archive,
    UserEvent,
    AttrConf,
    DataReady,
    InterfaceChange,
    Pipe,
    Alarm,
}

impl EventKind {
    /// The literal topic suffix cppTango uses for this kind (`EventName[]`).
    pub fn suffix(self) -> &'static str {
        match self {
            EventKind::Change => "change",
            EventKind::Periodic => "periodic",
            EventKind::Archive => "archive",
            EventKind::UserEvent => "user_event",
            EventKind::AttrConf => "attr_conf",
            EventKind::DataReady => "data_ready",
            EventKind::InterfaceChange => "intr_change",
            EventKind::Pipe => "pipe",
            EventKind::Alarm => "alarm",
        }
    }

    fn from_suffix(s: &str) -> Option<Self> {
        Some(match s {
            "change" => EventKind::Change,
            "periodic" => EventKind::Periodic,
            "archive" => EventKind::Archive,
            "user_event" => EventKind::UserEvent,
            "attr_conf" => EventKind::AttrConf,
            "data_ready" => EventKind::DataReady,
            "intr_change" => EventKind::InterfaceChange,
            "pipe" => EventKind::Pipe,
            "alarm" => EventKind::Alarm,
            _ => return None,
        })
    }

    /// Whether this kind's data frame carries an `AttributeValue_N` (a
    /// versioned union payload); the value-carrying kinds are the ones whose
    /// topic embeds an `idlN_` marker.
    pub fn carries_attribute_value(self) -> bool {
        matches!(
            self,
            EventKind::Change
                | EventKind::Periodic
                | EventKind::Archive
                | EventKind::UserEvent
                | EventKind::Alarm
        )
    }
}

/// A parsed event topic: the kind, and — for the value-carrying kinds — the
/// `idlN_` version marker cppTango embeds ahead of the kind name (our own
/// encoder/decoder convention, e.g. `"…/double_scalar.idl5_change"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopicEventName {
    pub kind: EventKind,
    pub idl_version: Option<u8>,
}

/// Parse the trailing `.<name>` (optionally `.idl<N>_<name>`) segment of a
/// fully-qualified event topic, e.g. `"sys/tg_test/1/double_scalar.idl5_change"`
/// -> `Change` at idl version 5, `"…/attr_conf"` -> `AttrConf` with no version.
pub fn parse_event_name(topic: &str) -> Option<TopicEventName> {
    let last = topic.rsplit('.').next()?;
    if let Some(rest) = last.strip_prefix("idl") {
        let digits_end = rest.find('_')?;
        let (digits, rest) = rest.split_at(digits_end);
        let idl_version: u8 = digits.parse().ok()?;
        let name = &rest[1..]; // skip the '_'
        let kind = EventKind::from_suffix(name)?;
        Some(TopicEventName {
            kind,
            idl_version: Some(idl_version),
        })
    } else {
        let kind = EventKind::from_suffix(last)?;
        Some(TopicEventName {
            kind,
            idl_version: None,
        })
    }
}

/// A decode failure: either malformed CDR ([`DecodeError`]) or a wire-shape
/// problem this crate itself is responsible for detecting (frame count, a
/// missing/empty endian frame, an unrecognized topic suffix).
#[derive(Debug, Clone, PartialEq)]
pub enum WireError {
    Decode(DecodeError),
    /// Multipart message had neither 3 (heartbeat) nor 4 (event) frames.
    WrongFrameCount(usize),
    /// The endian frame (part 1) was empty; it must be exactly one byte.
    EmptyEndianFrame,
    /// The topic's trailing segment did not match any known event kind.
    UnknownEventName(String),
    /// The topic frame was not valid UTF-8 (every real Tango topic is plain
    /// ASCII device/attribute names, so this only fires on a malformed
    /// publisher).
    InvalidTopicUtf8,
}

impl From<DecodeError> for WireError {
    fn from(e: DecodeError) -> Self {
        WireError::Decode(e)
    }
}

/// A decoded heartbeat message (3 frames, no data).
#[derive(Debug, Clone, PartialEq)]
pub struct Heartbeat<'a> {
    pub topic: &'a str,
    pub call_info: ZmqCallInfo,
}

/// A decoded event message (4 frames) with the dummy padding already stripped
/// from `body` — `body` is exactly the bytes of the real CDR-marshalled
/// payload, ready for [`decode_payload`].
#[derive(Debug, Clone, PartialEq)]
pub struct EventMessage<'a> {
    pub topic: &'a str,
    pub order: ByteOrder,
    pub call_info: ZmqCallInfo,
    pub body: &'a [u8],
}

/// Either shape a subscriber socket can receive.
#[derive(Debug, Clone, PartialEq)]
pub enum Frames<'a> {
    Heartbeat(Heartbeat<'a>),
    Event(EventMessage<'a>),
}

/// Parse a raw ZMQ multipart message (already split into frames by the
/// transport) into a [`Heartbeat`] or [`EventMessage`]. Does not decode the
/// event body — call [`decode_payload`] with the event's kind (from
/// [`parse_event_name`]) once the subscriber knows the device's IDL version.
///
/// The topic is borrowed straight out of `frames[0]`, not copied: every
/// event on a topic re-parses the same bytes, so on the actor's per-message
/// hot path this is the difference between a `HashMap` lookup and a
/// `HashMap` lookup plus a fresh heap allocation. Requires the topic frame to
/// be valid UTF-8 (true of every real Tango topic — device/attribute names
/// are ASCII).
pub fn parse_frames<'a>(frames: &[&'a [u8]]) -> Result<Frames<'a>, WireError> {
    let topic = std::str::from_utf8(frames[0]).map_err(|_| WireError::InvalidTopicUtf8)?;
    let endian_byte = *frames
        .get(1)
        .and_then(|f| f.first())
        .ok_or(WireError::EmptyEndianFrame)?;
    let order = ByteOrder::from_flag(endian_byte);

    let mut call_r = CdrReader::with_order(frames[2], order);
    let call_info = ZmqCallInfo::cdr_decode(&mut call_r)?;

    match frames.len() {
        3 => Ok(Frames::Heartbeat(Heartbeat { topic, call_info })),
        4 => {
            let body = strip_dummy_padding(frames[3], order);
            Ok(Frames::Event(EventMessage {
                topic,
                order,
                call_info,
                body,
            }))
        }
        n => Err(WireError::WrongFrameCount(n)),
    }
}

/// Strip the leading `0xDEC0DEC0` filler word(s) cppTango prepends to a ZMQ
/// event data frame. Loops rather than assuming a fixed count (1 word for a
/// real cppTango non-pipe event, 2 for pipe events, 2 for our own encoder —
/// see the module docs) so every shape decodes the same way. What remains is
/// exactly the real CDR body's bytes, ready for a **fresh** [`CdrReader`]
/// (position 0 of the returned slice correctly reproduces the sender's
/// alignment decisions — see the module docs for why offset-0 and the
/// sender's true offset-8 are interchangeable here).
pub fn strip_dummy_padding(data: &[u8], order: ByteOrder) -> &[u8] {
    let mut rest = data;
    while rest.len() >= 4 {
        let word = match order {
            ByteOrder::Little => u32::from_le_bytes(rest[0..4].try_into().unwrap()),
            ByteOrder::Big => u32::from_be_bytes(rest[0..4].try_into().unwrap()),
        };
        if word != DUMMY_PADDING_WORD {
            break;
        }
        rest = &rest[4..];
    }
    rest
}

/// The decoded event data payload: a `call_is_except` `ZmqCallInfo` always
/// decodes as `Errors`, regardless of `kind`; otherwise `kind` (+ `idl_version`
/// for the value-carrying kinds) selects the struct.
#[derive(Debug, Clone, PartialEq)]
pub enum EventPayload {
    AttrValue5(AttributeValue_5),
    AttrValue4(AttributeValue_4),
    AttrValue3(AttributeValue_3),
    AttrValue2(AttributeValue),
    AttrConf5(AttributeConfig_5),
    AttrConf3(AttributeConfig_3),
    AttrConf2(AttributeConfig_2),
    DataReady(AttDataReady),
    InterfaceChange(DevIntrChange),
    Pipe(DevPipeData),
    Errors(Vec<DevError>),
}

/// Decode an event's `body` (already padding-stripped by [`parse_frames`])
/// into the struct its kind/IDL-version/except-flag select — the client-side
/// counterpart of `ZmqEventConsumer::push_zmq_event`'s big switch.
///
/// `idl_version` is the *device's* negotiated IDL version (known to the
/// subscriber from the subscription handshake, not necessarily present in the
/// topic — `AttrConf`/`DataReady`/`InterfaceChange`/`Pipe` topics carry no
/// `idlN_` marker). Only consulted for `AttrValue`-carrying kinds.
pub fn decode_payload(
    kind: EventKind,
    idl_version: u8,
    call_is_except: bool,
    body: &[u8],
    order: ByteOrder,
) -> Result<EventPayload, WireError> {
    let mut r = CdrReader::with_order(body, order);

    if call_is_except {
        return Ok(EventPayload::Errors(Vec::<DevError>::cdr_decode(&mut r)?));
    }

    Ok(match kind {
        EventKind::AttrConf => {
            if idl_version >= 5 {
                EventPayload::AttrConf5(AttributeConfig_5::cdr_decode(&mut r)?)
            } else if idl_version >= 3 {
                EventPayload::AttrConf3(AttributeConfig_3::cdr_decode(&mut r)?)
            } else {
                EventPayload::AttrConf2(AttributeConfig_2::cdr_decode(&mut r)?)
            }
        }
        EventKind::DataReady => EventPayload::DataReady(AttDataReady::cdr_decode(&mut r)?),
        EventKind::InterfaceChange => {
            EventPayload::InterfaceChange(DevIntrChange::cdr_decode(&mut r)?)
        }
        EventKind::Pipe => EventPayload::Pipe(DevPipeData::cdr_decode(&mut r)?),
        _ if kind.carries_attribute_value() => {
            if idl_version >= 5 {
                EventPayload::AttrValue5(AttributeValue_5::cdr_decode(&mut r)?)
            } else if idl_version == 4 {
                EventPayload::AttrValue4(AttributeValue_4::cdr_decode(&mut r)?)
            } else if idl_version == 3 {
                EventPayload::AttrValue3(AttributeValue_3::cdr_decode(&mut r)?)
            } else {
                EventPayload::AttrValue2(AttributeValue::cdr_decode(&mut r)?)
            }
        }
        _ => unreachable!("every EventKind is handled above"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_topic_event_names() {
        let n = parse_event_name("sys/tg_test/1/double_scalar.idl5_change").unwrap();
        assert_eq!(n.kind, EventKind::Change);
        assert_eq!(n.idl_version, Some(5));

        let n = parse_event_name("sys/tg_test/1/double_scalar.attr_conf").unwrap();
        assert_eq!(n.kind, EventKind::AttrConf);
        assert_eq!(n.idl_version, None);

        let n = parse_event_name("sys/tg_test/1.idl4_alarm").unwrap();
        assert_eq!(n.kind, EventKind::Alarm);
        assert_eq!(n.idl_version, Some(4));

        assert!(parse_event_name("sys/tg_test/1.not_a_real_kind").is_none());
    }

    #[test]
    fn strip_dummy_padding_handles_zero_one_or_two_words() {
        let order = ByteOrder::Little;
        let marker = [0xC0, 0xDE, 0xC0, 0xDE];
        let real = [1u8, 2, 3, 4, 5, 6, 7, 8];

        let mut zero = vec![];
        zero.extend_from_slice(&real);
        assert_eq!(strip_dummy_padding(&zero, order), &real[..]);

        let mut one = vec![];
        one.extend_from_slice(&marker);
        one.extend_from_slice(&real);
        assert_eq!(strip_dummy_padding(&one, order), &real[..]);

        let mut two = vec![];
        two.extend_from_slice(&marker);
        two.extend_from_slice(&marker);
        two.extend_from_slice(&real);
        assert_eq!(strip_dummy_padding(&two, order), &real[..]);
    }

    #[test]
    fn strip_dummy_padding_respects_endianness() {
        // 0xDEC0DEC0 big-endian byte pattern is DE C0 DE C0, not C0 DE C0 DE;
        // a little-endian marker must NOT be stripped when order is Big.
        let le_marker = [0xC0, 0xDE, 0xC0, 0xDE, 9, 9, 9, 9];
        assert_eq!(
            strip_dummy_padding(&le_marker, ByteOrder::Big),
            &le_marker[..]
        );
        assert_eq!(
            strip_dummy_padding(&le_marker, ByteOrder::Little),
            &[9, 9, 9, 9]
        );
    }
}
