//! GIOP fragmentation (spec §15.4.9) — the transport-level splitting/reassembly
//! that makes payloads larger than a peer's `giopMaxMsgSize` (omniORB default
//! 2 MiB) correct. The concrete driver is a client reading a large image
//! attribute: cppTango fragments the reply, so the client must reassemble it.
//!
//! Two witnesses: (1) `fragment_message` → `reassemble` is the identity over a
//! real `giop::encode_reply` message (both versions, both byte orders), and the
//! reassembled message decodes to the original payload; (2) a *hand-built*,
//! cppTango-shaped GIOP 1.2 fragment stream reassembles and decodes — proving the
//! receive path against a foreign framing, not just our own emitter.

use tango_codec::cdr::{ByteOrder, Cdr};
use tango_codec::fragment::{self, FragmentError};
use tango_codec::giop::{self, Version};

/// A reply whose body is `sequence<long>` of `n` elements — big enough to force
/// fragmentation at a small max size. Returns `(logical_message, payload)`.
fn big_reply(version: Version, order: ByteOrder, n: usize) -> (Vec<u8>, Vec<i32>) {
    let payload: Vec<i32> = (0..n as i32).collect();
    let msg = giop::encode_reply(version, order, 77, giop::NO_EXCEPTION, |w| {
        payload.cdr_encode(w)
    });
    (msg, payload)
}

fn decode_reply_longs(msg: &[u8]) -> Vec<i32> {
    let parsed = giop::parse_reply(msg).expect("parse_reply");
    let mut r = parsed.body_reader(msg);
    let v = Vec::<i32>::cdr_decode(&mut r).expect("decode payload");
    assert!(r.at_end(), "reassembled body should decode exactly");
    v
}

#[test]
fn fragment_then_reassemble_is_identity_all_versions_orders() {
    for version in [Version::V1_1, Version::V1_2] {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let (logical, payload) = big_reply(version, order, 300); // ~1.2 KiB body
            let frames = fragment::fragment_message(&logical, 64).expect("fragment");
            assert!(frames.len() > 1, "expected multiple frames for {version:?}");

            // Every frame fits the budget; every non-last frame body is a multiple
            // of 8 octets (the spec alignment rule).
            for (i, f) in frames.iter().enumerate() {
                assert!(f.len() <= 64, "frame {i} exceeds max size");
                if i + 1 < frames.len() {
                    let body_len = f.len() - giop::MSG_HEADER_SIZE;
                    assert_eq!(body_len % 8, 0, "non-final frame {i} body not 8-aligned");
                }
            }

            let joined = fragment::split_and_join(&logical, 64).expect("split_and_join");
            assert_eq!(
                joined, logical,
                "reassembly is not the identity ({version:?}, {order:?})"
            );
            assert_eq!(decode_reply_longs(&joined), payload);
        }
    }
}

#[test]
fn small_message_is_a_single_frame() {
    let (logical, _) = big_reply(Version::V1_2, ByteOrder::Little, 2);
    let frames = fragment::fragment_message(&logical, fragment::DEFAULT_MAX_MESSAGE_SIZE).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0], logical);
}

#[test]
fn giop_1_0_cannot_fragment() {
    let (logical, _) = big_reply(Version::V1_0, ByteOrder::Little, 300);
    assert_eq!(
        fragment::fragment_message(&logical, 64),
        Err(FragmentError::CannotFragment)
    );
}

#[test]
fn lead_frame_carries_type_and_fragment_bit() {
    let (logical, _) = big_reply(Version::V1_2, ByteOrder::Little, 300);
    let frames = fragment::fragment_message(&logical, 64).unwrap();

    let lead = giop::parse_message_header(&frames[0]).unwrap();
    assert_eq!(lead.msg_type, giop::MSG_REPLY);
    assert!(
        lead.more_fragments(),
        "lead frame must set the fragment bit"
    );

    let last = giop::parse_message_header(frames.last().unwrap()).unwrap();
    assert_eq!(last.msg_type, giop::MSG_FRAGMENT);
    assert!(
        !last.more_fragments(),
        "final frame must clear the fragment bit"
    );

    for f in &frames[1..] {
        assert_eq!(
            giop::parse_message_header(f).unwrap().msg_type,
            giop::MSG_FRAGMENT
        );
    }
}

// ---- foreign-shaped GIOP 1.2 fragment stream (the receive path) ------------

/// Hand-build a 12-byte GIOP header (little-endian size), independent of the
/// crate's emitter — so this mimics what a cppTango peer puts on the wire.
fn hdr(minor: u8, flags: u8, msg_type: u8, size: u32) -> Vec<u8> {
    let mut h = Vec::new();
    h.extend_from_slice(b"GIOP");
    h.extend_from_slice(&[1, minor, flags, msg_type]);
    h.extend_from_slice(&size.to_le_bytes());
    h
}

#[test]
fn reassembles_hand_built_1_2_fragment_stream() {
    // The message we expect to recover: a 1.2 reply carrying sequence<long>.
    let (logical, payload) = big_reply(Version::V1_2, ByteOrder::Little, 50);
    let body = &logical[giop::MSG_HEADER_SIZE..]; // reply header + payload
    let request_id = 77u32; // the reply's request_id

    // Split the body at an arbitrary 8-octet boundary into two hand-framed pieces:
    // a lead Reply frame (fragment bit set) and one 1.2 Fragment (request_id + rest).
    let split = 16; // multiple of 8, < body.len()
    assert!(split % 8 == 0 && split < body.len());

    let mut lead = hdr(
        2,
        giop::BYTE_ORDER_BIT | giop::FRAGMENT_BIT,
        giop::MSG_REPLY,
        split as u32,
    );
    lead.extend_from_slice(&body[..split]);

    let rest = &body[split..];
    let mut frag = hdr(
        2,
        giop::BYTE_ORDER_BIT,
        giop::MSG_FRAGMENT,
        (4 + rest.len()) as u32,
    );
    frag.extend_from_slice(&request_id.to_le_bytes()); // FragmentHeader_1_2
    frag.extend_from_slice(rest);

    let joined = fragment::reassemble(&[&lead, &frag]).expect("reassemble foreign stream");
    assert_eq!(
        joined, logical,
        "reassembled foreign stream differs from the original"
    );
    assert_eq!(decode_reply_longs(&joined), payload);
}

#[test]
fn streaming_reassembler_matches_batch() {
    let (logical, _) = big_reply(Version::V1_2, ByteOrder::Little, 300);
    let frames = fragment::fragment_message(&logical, 128).unwrap();

    let mut r = fragment::Reassembler::new();
    let mut out = None;
    for (i, f) in frames.iter().enumerate() {
        match r.push(f).unwrap() {
            Some(msg) => {
                assert_eq!(i, frames.len() - 1, "completed before the final frame");
                out = Some(msg);
            }
            None => assert!(i < frames.len() - 1),
        }
    }
    assert_eq!(out.unwrap(), logical);
}

#[test]
fn rejects_request_id_mismatch() {
    let (logical, _) = big_reply(Version::V1_2, ByteOrder::Little, 50);
    let body = &logical[giop::MSG_HEADER_SIZE..];
    let split = 16;

    let mut lead = hdr(
        2,
        giop::BYTE_ORDER_BIT | giop::FRAGMENT_BIT,
        giop::MSG_REPLY,
        split as u32,
    );
    lead.extend_from_slice(&body[..split]);

    let rest = &body[split..];
    let mut frag = hdr(
        2,
        giop::BYTE_ORDER_BIT,
        giop::MSG_FRAGMENT,
        (4 + rest.len()) as u32,
    );
    frag.extend_from_slice(&999u32.to_le_bytes()); // wrong request_id (should be 77)
    frag.extend_from_slice(rest);

    match fragment::reassemble(&[&lead, &frag]) {
        Err(FragmentError::RequestIdMismatch {
            expected: 77,
            got: 999,
        }) => {}
        other => panic!("expected RequestIdMismatch, got {other:?}"),
    }
}

#[test]
fn rejects_lead_frame_that_is_itself_a_fragment() {
    let mut frag = hdr(2, giop::BYTE_ORDER_BIT, giop::MSG_FRAGMENT, 4);
    frag.extend_from_slice(&[0, 0, 0, 0]); // a lone FragmentHeader, no lead frame
    let mut r = fragment::Reassembler::new();
    assert_eq!(r.push(&frag), Err(FragmentError::ExpectedLeadFrame));
}
