//! GIOP/IIOP message-framing conformance.
//!
//! Two witnesses, mirroring `differential.rs` one layer up (the message frame,
//! not just the CDR body):
//!
//!   * **header goldens** — `Tango.CDR.Interp` encodes a canonical sample of each
//!     GIOP header struct off the same IR; the generated Rust `giop::roundtrip`
//!     decode∘encodes those oracle bytes byte-identically (all three versions);
//!   * **message goldens** — `Tango.GIOP` (the live-cppTango-proven GIOP 1.0
//!     framer) emits whole request/reply messages; the Rust framing reproduces
//!     them byte-for-byte and parses them back to the same fields.
//!
//! Versions 1.1/1.2 have no local byte oracle (`Tango.GIOP` speaks 1.0), so they
//! are pinned by internal encode→parse round-trips — exactly how the Elixir
//! `giop_ir_diff_test` treats 1.2.

use std::path::Path;

use serde_json::Value;
use tango_codec::cdr::{ByteOrder, Cdr, DecodeError};
use tango_codec::giop::{self, Version};
use tango_codec::server::Dispatch;

fn giop_fixtures() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("giop_fixtures.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read {}: {e}\nrun scripts/gen_rust.exs first",
            path.display()
        )
    });
    serde_json::from_str(&raw).expect("giop_fixtures.json is valid JSON")
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---- header goldens (all three versions) ----------------------------------

#[test]
fn header_goldens_reproduce_oracle_bytes() {
    let fx = giop_fixtures();
    let headers = fx["headers"].as_array().expect("headers[]");
    assert!(
        !headers.is_empty(),
        "no header fixtures — run scripts/gen_rust.exs"
    );

    let mut covered = 0usize;
    let mut failures = Vec::new();

    for f in headers {
        let name = f["name"].as_str().expect("fixture.name");
        let expected = hex_to_bytes(f["hex"].as_str().expect("fixture.hex"));

        match giop::roundtrip(name, &expected) {
            Some(Ok(got)) if got == expected => covered += 1,
            Some(Ok(got)) => failures.push(format!(
                "{name}: byte mismatch\n  expected {}\n  got      {}",
                hex(&expected),
                hex(&got)
            )),
            Some(Err(e)) => failures.push(format!("{name}: decode error {e:?}")),
            None => failures.push(format!("{name}: not covered by giop::roundtrip")),
        }
    }

    println!(
        "[giop headers] {covered}/{} goldens reproduced byte-identically",
        headers.len()
    );
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

// ---- full-message goldens vs the live-proven GIOP 1.0 oracle ---------------

fn message_hex(name: &str) -> Vec<u8> {
    let fx = giop_fixtures();
    let msg = fx["messages"]
        .as_array()
        .expect("messages[]")
        .iter()
        .find(|m| m["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("no message fixture {name}"));
    hex_to_bytes(msg["hex"].as_str().expect("fixture.hex"))
}

#[test]
fn request_1_0_frames_and_parses_like_oracle() {
    // Same params the oracle (scripts/gen_rust.exs) used.
    let object_key = b"Tango/sys/tg_test/1";
    let expected = message_hex("request/command_inout_1_0");

    let got = giop::encode_request(
        Version::V1_0,
        ByteOrder::Little,
        7,
        object_key,
        "command_inout",
        |_w| {}, // empty argument body
    );
    assert_eq!(
        hex(&got),
        hex(&expected),
        "request framing differs from Tango.GIOP"
    );

    let parsed = giop::parse_request(&expected).expect("parse_request");
    assert_eq!(parsed.header.version, Version::V1_0);
    assert_eq!(parsed.header.order, ByteOrder::Little);
    assert_eq!(parsed.request_id, 7);
    assert_eq!(parsed.object_key, object_key);
    assert_eq!(parsed.operation, "command_inout");
    assert!(parsed.response_expected);
    // The empty body sits exactly at the end of the message.
    assert_eq!(parsed.body_offset, expected.len());
}

#[test]
fn reply_1_0_empty_frames_and_parses_like_oracle() {
    let expected = message_hex("reply/ok_empty_1_0");

    let got = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        42,
        giop::NO_EXCEPTION,
        |_w| {},
    );
    assert_eq!(
        hex(&got),
        hex(&expected),
        "reply framing differs from Tango.GIOP"
    );

    let parsed = giop::parse_reply(&expected).expect("parse_reply");
    assert_eq!(parsed.request_id, 42);
    assert_eq!(parsed.reply_status, giop::NO_EXCEPTION);
    // Reply header is 12 bytes -> body at message offset 24.
    assert_eq!(parsed.body_offset, 24);
}

#[test]
fn reply_1_0_double_body_aligns_like_oracle() {
    // Proves the body lands 8-aligned (offset 24) so an f64 return matches the
    // oracle byte-for-byte — the property `frame_dispatch` relies on.
    let expected = message_hex("reply/ok_double_1_0");

    let got = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        42,
        giop::NO_EXCEPTION,
        |w| w.f64(2.5),
    );
    assert_eq!(
        hex(&got),
        hex(&expected),
        "reply double body differs from Tango.GIOP"
    );

    let parsed = giop::parse_reply(&expected).expect("parse_reply");
    let mut r = parsed.body_reader(&expected);
    assert_eq!(f64::cdr_decode(&mut r).unwrap(), 2.5);
}

// ---- the Dispatch bridge (docs/15 §F.2) -----------------------------------

#[test]
fn frame_dispatch_maps_reply_and_fault_to_statuses() {
    // A Reply frames as NO_EXCEPTION and reproduces the empty-body oracle.
    let reply = Dispatch::Reply(Vec::new());
    let framed = giop::frame_dispatch(Version::V1_0, ByteOrder::Little, 42, &reply).unwrap();
    assert_eq!(hex(&framed), hex(&message_hex("reply/ok_empty_1_0")));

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
