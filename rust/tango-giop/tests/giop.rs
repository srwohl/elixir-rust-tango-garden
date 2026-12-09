//! GIOP framing against CORBA wire layouts, plus versioned round-trips.

use tango_cdr::{ByteOrder, Cdr, DecodeError};
use tango_giop::giop::{self, Version};
use tango_giop::Dispatch;

#[test]
fn header_components_round_trip_spec_layouts() {
    // Little-endian CDR, laid out independently from the GIOP codec. Include
    // nonempty contexts and keys to exercise sequence lengths and padding.
    let cases: [(&str, &[u8]); 9] = [
        (
            "ReplyHeader_1_0",
            // One context (ID 17, data "ctx"), pad, request ID 9, USER_EXCEPTION.
            b"\x01\0\0\0\x11\0\0\0\x03\0\0\0ctx\0\x09\0\0\0\x01\0\0\0",
        ),
        (
            "ReplyHeader_1_2",
            // Request ID and status precede the context count in GIOP 1.2.
            b"\x0a\0\0\0\x05\0\0\0\0\0\0\0",
        ),
        ("ReplyStatusType", b"\x02\0\0\0"),
        ("ReplyStatusType_1_2", b"\x04\0\0\0"),
        (
            "RequestHeader_1_0",
            // Zero contexts, ID 3, response expected, key "k", op "get", principal "p".
            b"\0\0\0\0\x03\0\0\0\x01\0\0\0\x01\0\0\0k\0\0\0\x04\0\0\0get\0\x01\0\0\0p",
        ),
        (
            "RequestHeader_1_1",
            // Same field order as 1.0, with three explicit reserved octets after the boolean.
            b"\0\0\0\0\x04\0\0\0\0\0\0\0\x02\0\0\0id\0\0\x04\0\0\0put\0\0\0\0\0",
        ),
        (
            "RequestHeader_1_2",
            // ID 5, response flags, KeyAddr discriminant + pad, key "o", op "get", zero contexts.
            b"\x05\0\0\0\x03\0\0\0\0\0\0\0\x01\0\0\0o\0\0\0\x04\0\0\0get\0\0\0\0\0",
        ),
        ("ServiceContext", b"\x07\0\0\0\x02\0\0\0sc"),
        ("TargetAddress", b"\0\0\0\0\x02\0\0\0ta"),
    ];
    for (name, expected) in cases {
        assert_eq!(
            giop::roundtrip(name, expected).unwrap().unwrap(),
            expected,
            "{name}"
        );
    }
}

// Header declares 12 bytes: empty service contexts, request ID 19, NO_EXCEPTION.
const EMPTY_REPLY_1_0: &[u8] = b"GIOP\x01\x00\x01\x01\x0c\0\0\0\0\0\0\0\x13\0\0\0\0\0\0\0";

#[test]
fn request_1_0_matches_the_corba_wire_layout() {
    // Big-endian Request, 36 bytes after the message header. Empty service
    // contexts, ID 17, response expected, key "key", op "ping", no principal.
    let expected = b"GIOP\x01\0\0\0\0\0\0\x24\
                     \0\0\0\0\0\0\0\x11\x01\0\0\0\
                     \0\0\0\x03key\0\0\0\0\x05ping\0\0\0\0\0\0\0\0";
    let got = giop::encode_request(Version::V1_0, ByteOrder::Big, 17, b"key", "ping", |_| {});
    assert_eq!(&got, expected);

    let parsed = giop::parse_request(expected).unwrap();
    assert_eq!(parsed.header.version, Version::V1_0);
    assert_eq!(parsed.header.order, ByteOrder::Big);
    assert_eq!(parsed.request_id, 17);
    assert_eq!(parsed.object_key, b"key");
    assert_eq!(parsed.operation, "ping");
    assert!(parsed.response_expected);
    assert_eq!(parsed.body_offset, expected.len());
}

#[test]
fn reply_1_0_without_a_body_matches_the_corba_wire_layout() {
    let got = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        19,
        giop::NO_EXCEPTION,
        |_| {},
    );
    assert_eq!(got, EMPTY_REPLY_1_0);

    let parsed = giop::parse_reply(EMPTY_REPLY_1_0).unwrap();
    assert_eq!(parsed.request_id, 19);
    assert_eq!(parsed.reply_status, giop::NO_EXCEPTION);
    assert_eq!(parsed.body_offset, 24);
    assert!(parsed.body_reader(EMPTY_REPLY_1_0).at_end());
}

#[test]
fn reply_1_0_double_is_aligned_to_message_offset_24() {
    // Big-endian Reply with 12 bytes of reply header, then the 8-byte body.
    let expected = b"GIOP\x01\0\0\x01\0\0\0\x14\
                     \0\0\0\0\0\0\0\x17\0\0\0\0\xc0\x19\0\0\0\0\0\0";
    let got = giop::encode_reply(Version::V1_0, ByteOrder::Big, 23, giop::NO_EXCEPTION, |w| {
        w.f64(-6.25);
    });
    assert_eq!(&got, expected);

    let parsed = giop::parse_reply(expected).unwrap();
    assert_eq!(parsed.body_offset, 24);
    let mut r = parsed.body_reader(expected);
    assert_eq!(f64::cdr_decode(&mut r).unwrap(), -6.25);
    assert!(r.at_end());
}

// ---- the Dispatch bridge (docs/15 §F.2) -----------------------------------

#[test]
fn frame_dispatch_maps_reply_and_fault_to_statuses() {
    // A Reply frames as NO_EXCEPTION with an empty body.
    let reply = Dispatch::Reply(Vec::new());
    let framed = giop::frame_dispatch(Version::V1_0, ByteOrder::Little, 19, &reply).unwrap();
    assert_eq!(framed, EMPTY_REPLY_1_0);

    // A Fault carries a body and frames as USER_EXCEPTION.
    let fault = Dispatch::Fault(vec![1, 2, 3, 4]);
    let framed = giop::frame_dispatch(Version::V1_0, ByteOrder::Little, 7, &fault).unwrap();
    let parsed = giop::parse_reply(&framed).expect("parse fault reply");
    assert_eq!(parsed.reply_status, giop::USER_EXCEPTION);
    assert_eq!(parsed.request_id, 7);
    assert_eq!(&framed[parsed.body_offset..], &[1, 2, 3, 4]);

    // Non-reply outcomes are not framed here (the transport decides them).
    assert!(
        giop::frame_dispatch(Version::V1_0, ByteOrder::Little, 1, &Dispatch::UnknownOp).is_none()
    );
}

// ---- version dispatch: 1.1 / 1.2 internal round-trips ---------------------

fn roundtrip_request(version: Version, order: ByteOrder) {
    let object_key = b"Tango/sys/tg_test/1";
    // A double argument exercises the message-origin alignment across the
    // variable-length header (object_key + operation), which is where a naive
    // offset-0 decode would misalign.
    let msg = giop::encode_request(version, order, 9, object_key, "command_inout", |w| {
        w.string("cmd");
        w.f64(2.5);
    });

    let parsed = giop::parse_request(&msg).expect("parse_request");
    assert_eq!(parsed.header.version, version);
    assert_eq!(parsed.request_id, 9);
    assert_eq!(parsed.object_key, object_key);
    assert_eq!(parsed.operation, "command_inout");
    assert!(parsed.response_expected);

    let mut r = parsed.body_reader(&msg);
    assert_eq!(String::cdr_decode(&mut r).unwrap(), "cmd");
    assert_eq!(f64::cdr_decode(&mut r).unwrap(), 2.5);
    assert!(r.at_end(), "body reader should consume exactly the args");
}

fn roundtrip_reply(version: Version, order: ByteOrder, status: u32) {
    let msg = giop::encode_reply(version, order, 13, status, |w| {
        w.string("hello");
        w.f64(-1.25);
    });
    let parsed = giop::parse_reply(&msg).expect("parse_reply");
    assert_eq!(parsed.header.version, version);
    assert_eq!(parsed.request_id, 13);
    assert_eq!(parsed.reply_status, status);

    let mut r = parsed.body_reader(&msg);
    assert_eq!(String::cdr_decode(&mut r).unwrap(), "hello");
    assert_eq!(f64::cdr_decode(&mut r).unwrap(), -1.25);
    assert!(r.at_end());
}

#[test]
fn request_round_trips_all_versions_both_orders() {
    for v in [Version::V1_0, Version::V1_1, Version::V1_2] {
        for o in [ByteOrder::Little, ByteOrder::Big] {
            roundtrip_request(v, o);
        }
    }
}

#[test]
fn reply_round_trips_all_versions() {
    for v in [Version::V1_0, Version::V1_1, Version::V1_2] {
        // NEEDS_ADDRESSING_MODE (5) only exists in the 1.2 status enum.
        let statuses: &[u32] = if v == Version::V1_2 {
            &[giop::NO_EXCEPTION, giop::USER_EXCEPTION, 5]
        } else {
            &[
                giop::NO_EXCEPTION,
                giop::USER_EXCEPTION,
                giop::LOCATION_FORWARD,
            ]
        };
        for &s in statuses {
            roundtrip_reply(v, ByteOrder::Little, s);
        }
    }
}

#[test]
fn body_alignment_records_the_1_2_rule() {
    assert_eq!(Version::V1_0.body_alignment(), None);
    assert_eq!(Version::V1_1.body_alignment(), None);
    assert_eq!(Version::V1_2.body_alignment(), Some(8));
}

#[test]
fn message_header_parse_rejects_bad_magic_and_short_buffers() {
    assert_eq!(
        giop::parse_message_header(b"NOPE01234567"),
        Err(DecodeError::BadGiopMagic)
    );
    match giop::parse_message_header(b"GIOP") {
        Err(DecodeError::Truncated { .. }) => {}
        other => panic!("expected Truncated, got {other:?}"),
    }
}
