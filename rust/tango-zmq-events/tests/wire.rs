//! ZMQ event wire decode against BEAM-generated golden frames.
//!
//! `rust/fixtures/zmq_event_fixtures.json` is produced by `tango_ex`'s
//! `Tango.Event` (the omniORB/cppTango-proven encoder, docs/04's corpus) via
//! `scripts/gen_rust.exs` — the same oracle-fixture pattern `tango-giop`'s
//! `tests/giop.rs` uses. Two fixtures (`double_scalar_change`,
//! `double_spectrum_change`) carry `ATT_DOUBLE` data specifically to exercise
//! the `0xDEC0DEC0` padding-strip / alignment path documented in
//! `src/wire.rs` — each is decoded both with the padding our own encoder
//! emits (two dummy words) and with the padding trimmed to one word, the
//! shape a real cppTango server puts on the wire for non-pipe events. Both
//! must decode to the identical value.

use std::path::Path;

use serde_json::Value;
use tango_cdr::ByteOrder;
use tango_types::generated::{AttrValUnion, AttributeValue_5};
use tango_zmq_events::wire::{
    decode_payload, parse_event_name, parse_frames, strip_dummy_padding, EventKind, EventPayload,
    Frames,
};

fn fixtures() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/zmq_event_fixtures.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read {}: {e}\nrun scripts/gen_rust.exs first",
            path.display()
        )
    });
    serde_json::from_str(&raw).expect("zmq_event_fixtures.json is valid JSON")
}

fn fixture(name: &str) -> Value {
    fixtures()
        .into_iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("no fixture named {name}"))
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
        .collect()
}

fn str_field(f: &Value, key: &str) -> String {
    f[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} field"))
        .to_string()
}

fn parse_and_decode(f: &Value, idl_version: u8) -> (EventKind, EventPayload) {
    let topic = str_field(f, "topic").into_bytes();
    let endian = hex_to_bytes(&str_field(f, "endian"));
    let call = hex_to_bytes(&str_field(f, "call"));
    let data = hex_to_bytes(&str_field(f, "data"));
    let frames: [&[u8]; 4] = [&topic, &endian, &call, &data];

    let msg = match parse_frames(&frames).expect("parse_frames") {
        Frames::Event(m) => m,
        Frames::Heartbeat(_) => panic!("expected an event, got a heartbeat"),
    };

    let name = parse_event_name(&msg.topic).expect("known event name");
    let payload = decode_payload(
        name.kind,
        idl_version,
        msg.call_info.call_is_except,
        msg.body,
        msg.order,
    )
    .expect("decode_payload");

    (name.kind, payload)
}

#[test]
fn heartbeat_round_trips() {
    let f = fixture("heartbeat");
    let topic = str_field(&f, "topic").into_bytes();
    let endian = hex_to_bytes(&str_field(&f, "endian"));
    let call = hex_to_bytes(&str_field(&f, "call"));
    let frames: [&[u8]; 3] = [&topic, &endian, &call];

    match parse_frames(&frames).unwrap() {
        Frames::Heartbeat(hb) => {
            assert_eq!(hb.topic, str_field(&f, "topic"));
            assert_eq!(hb.call_info.version, 1);
        }
        Frames::Event(_) => panic!("expected a heartbeat"),
    }
}

/// The alignment regression test: an `ATT_DOUBLE` scalar (8-byte-aligned
/// data) must decode to the exact bit pattern the BEAM encoder wrote, both
/// with our own encoder's padding (two dummy words) and with the padding
/// reduced to the single leftover word a real cppTango non-pipe event puts on
/// the wire (see `src/wire.rs`'s module docs).
#[test]
fn double_scalar_survives_both_padding_shapes() {
    let f = fixture("double_scalar_change");
    let (kind, payload) = parse_and_decode(&f, 5);
    assert_eq!(kind, EventKind::Change);
    let EventPayload::AttrValue5(AttributeValue_5 {
        value: AttrValUnion::ATT_DOUBLE(values),
        name,
        ..
    }) = payload
    else {
        panic!("expected AttrValue5/ATT_DOUBLE");
    };
    assert_eq!(name, "double_scalar");
    assert_eq!(values, vec![123_456.789012345_f64]);

    // Real cppTango non-pipe events leave only one dummy word (4 bytes), not
    // two (8 bytes) — drop the first 4 bytes of the data frame and confirm
    // the decode is unaffected.
    let order = ByteOrder::from_flag(hex_to_bytes(&str_field(&f, "endian"))[0]);
    let full_data = hex_to_bytes(&str_field(&f, "data"));
    assert_eq!(
        &full_data[0..8],
        &[0xC0, 0xDE, 0xC0, 0xDE, 0xC0, 0xDE, 0xC0, 0xDE]
    );
    let four_byte_padded = &full_data[4..];

    let stripped = strip_dummy_padding(four_byte_padded, order);
    let payload = decode_payload(EventKind::Change, 5, false, stripped, order).unwrap();
    let EventPayload::AttrValue5(AttributeValue_5 {
        value: AttrValUnion::ATT_DOUBLE(values2),
        ..
    }) = payload
    else {
        panic!("expected AttrValue5/ATT_DOUBLE");
    };
    assert_eq!(values2, vec![123_456.789012345_f64]);
}

#[test]
fn double_spectrum_array_survives_both_padding_shapes() {
    let f = fixture("double_spectrum_change");
    let (_kind, payload) = parse_and_decode(&f, 5);
    let EventPayload::AttrValue5(AttributeValue_5 {
        value: AttrValUnion::ATT_DOUBLE(values),
        r_dim,
        ..
    }) = payload
    else {
        panic!("expected AttrValue5/ATT_DOUBLE");
    };
    assert_eq!(values, vec![1.5, 2.5, 3.5, 4.5]);
    assert_eq!(r_dim.dim_x, 4);

    let order = ByteOrder::from_flag(hex_to_bytes(&str_field(&f, "endian"))[0]);
    let full_data = hex_to_bytes(&str_field(&f, "data"));
    let four_byte_padded = &full_data[4..];
    let stripped = strip_dummy_padding(four_byte_padded, order);
    let payload = decode_payload(EventKind::Change, 5, false, stripped, order).unwrap();
    let EventPayload::AttrValue5(AttributeValue_5 {
        value: AttrValUnion::ATT_DOUBLE(values2),
        ..
    }) = payload
    else {
        panic!("expected AttrValue5/ATT_DOUBLE");
    };
    assert_eq!(values2, vec![1.5, 2.5, 3.5, 4.5]);
}

#[test]
fn long_scalar_ordinary_path_unaffected() {
    let f = fixture("long_scalar_change");
    let (_kind, payload) = parse_and_decode(&f, 5);
    let EventPayload::AttrValue5(AttributeValue_5 {
        value: AttrValUnion::ATT_LONG(values),
        name,
        ..
    }) = payload
    else {
        panic!("expected AttrValue5/ATT_LONG");
    };
    assert_eq!(name, "long_scalar");
    assert_eq!(values, vec![42]);
}

#[test]
fn error_event_decodes_dev_error_list() {
    let f = fixture("error_event");
    let topic = str_field(&f, "topic").into_bytes();
    let endian = hex_to_bytes(&str_field(&f, "endian"));
    let call = hex_to_bytes(&str_field(&f, "call"));
    let data = hex_to_bytes(&str_field(&f, "data"));
    let frames: [&[u8]; 4] = [&topic, &endian, &call, &data];

    let msg = match parse_frames(&frames).unwrap() {
        Frames::Event(m) => m,
        Frames::Heartbeat(_) => panic!("expected an event"),
    };
    assert!(msg.call_info.call_is_except);

    let name = parse_event_name(&msg.topic).unwrap();
    let payload = decode_payload(
        name.kind,
        5,
        msg.call_info.call_is_except,
        msg.body,
        msg.order,
    )
    .unwrap();
    let EventPayload::Errors(errors) = payload else {
        panic!("expected Errors");
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].reason, "API_AttrNotFound");
}
