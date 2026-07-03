//! `ClientConnection` conformance: request framing, reply matching, partial-read
//! buffering, fragmentation, and the non-Reply message shapes a real peer can
//! send. Message goldens (`giop_fixtures.json`) are the same live-cppTango
//! oracle bytes `tango-giop/tests/giop.rs` already pins one layer down.

use std::path::Path;

use serde_json::Value;
use tango_cdr::{ByteOrder, Cdr};
use tango_giop::giop::{self, Version};
use tango_iiop::connection::{ClientConnection, ConnectionError, Event};

fn giop_fixtures() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/giop_fixtures.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read {}: {e}\nrun scripts/gen_rust.exs first",
            path.display()
        )
    });
    serde_json::from_str(&raw).expect("giop_fixtures.json is valid JSON")
}

fn message_fixture(name: &str) -> Vec<u8> {
    let fixtures = giop_fixtures();
    let hex = fixtures["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("message fixture {name} not found"))["hex"]
        .as_str()
        .unwrap();
    hex_to_bytes(hex)
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
        .collect()
}

#[test]
fn submit_request_encodes_a_matching_giop_request() {
    let mut conn = ClientConnection::new(Version::V1_0);
    let id = conn.submit_request(b"sys/tg_test/1", "state", &[]);

    let expected = giop::encode_request(
        Version::V1_0,
        ByteOrder::Little,
        id,
        b"sys/tg_test/1",
        "state",
        |_| {},
    );
    assert_eq!(conn.poll_transmit(), Some(expected));
    assert_eq!(conn.poll_transmit(), None, "queue drains to nothing");
}

#[test]
fn submit_raw_request_replays_a_frame_this_connection_never_built() {
    // Encode a request with an arbitrary id, as if captured from another
    // client, then feed it in verbatim rather than via `submit_request`.
    let captured_id = 123_456;
    let frame = giop::encode_request(
        Version::V1_0,
        ByteOrder::Little,
        captured_id,
        b"sys/database/2",
        "ping",
        |_| {},
    );

    let mut conn = ClientConnection::new(Version::V1_0);
    let id = conn
        .submit_raw_request(frame.clone())
        .expect("submit_raw_request");
    assert_eq!(id, captured_id);
    assert_eq!(conn.poll_transmit(), Some(frame));

    let reply = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        captured_id,
        giop::NO_EXCEPTION,
        |_| {},
    );
    conn.handle_input(&reply).unwrap();
    match conn.poll_event() {
        Some(Event::Reply(reply)) => assert_eq!(reply.request_id, captured_id),
        other => panic!("expected Reply, got {other:?}"),
    }
}

#[test]
fn unfragmented_reply_completes_immediately() {
    let mut conn = ClientConnection::new(Version::V1_0);
    let id = conn.submit_request(b"sys/tg_test/1", "state", &[]);
    conn.poll_transmit(); // drain the request

    let msg = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        id,
        giop::NO_EXCEPTION,
        |w| {
            5i32.cdr_encode(w) // an arbitrary DevState ordinal
        },
    );
    conn.handle_input(&msg).expect("handle_input");

    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            assert_eq!(reply.request_id, id);
            assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
            let mut r = reply.body_reader();
            assert_eq!(i32::cdr_decode(&mut r).unwrap(), 5);
            assert!(r.at_end());
        }
        other => panic!("expected a Reply event, got {other:?}"),
    }
    assert_eq!(conn.poll_event(), None);
}

#[test]
fn handle_input_buffers_partial_frames_across_calls() {
    let mut conn = ClientConnection::new(Version::V1_0);
    let id = conn.submit_request(b"sys/tg_test/1", "state", &[]);
    conn.poll_transmit();

    let msg = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        id,
        giop::NO_EXCEPTION,
        |w| w.buf.extend_from_slice(b"\x2a\x00\x00\x00"),
    );

    // Feed it split mid-header and mid-body: no event until the last byte.
    let (head, tail) = msg.split_at(giop::MSG_HEADER_SIZE - 2);
    conn.handle_input(head).unwrap();
    assert_eq!(conn.poll_event(), None, "header incomplete");

    let (mid, rest) = tail.split_at(tail.len() - 1);
    conn.handle_input(mid).unwrap();
    assert_eq!(conn.poll_event(), None, "one byte still missing");

    conn.handle_input(rest).unwrap();
    assert!(matches!(conn.poll_event(), Some(Event::Reply(_))));
}

#[test]
fn reply_for_an_unsubmitted_request_id_is_a_connection_error() {
    let mut conn = ClientConnection::new(Version::V1_0);
    let msg = giop::encode_reply(
        Version::V1_0,
        ByteOrder::Little,
        999,
        giop::NO_EXCEPTION,
        |_| {},
    );
    assert_eq!(
        conn.handle_input(&msg),
        Err(ConnectionError::UnknownRequestId(999))
    );
}

#[test]
fn unexpected_message_type_from_a_server_is_a_connection_error() {
    let mut conn = ClientConnection::new(Version::V1_0);
    // A client never receives a Request; a peer sending one is a protocol bug.
    let bogus = giop::encode_message(
        Version::V1_0,
        ByteOrder::Little,
        giop::MSG_REQUEST,
        |_| {},
        |_| {},
    );
    assert_eq!(
        conn.handle_input(&bogus),
        Err(ConnectionError::UnexpectedMessageType(giop::MSG_REQUEST))
    );
}

#[test]
fn message_error_and_close_connection_and_eof_all_surface_as_events() {
    let mut conn = ClientConnection::new(Version::V1_0);

    let err_frame = giop::encode_message(
        Version::V1_0,
        ByteOrder::Little,
        giop::MSG_MESSAGE_ERROR,
        |_| {},
        |_| {},
    );
    conn.handle_input(&err_frame).unwrap();
    assert_eq!(conn.poll_event(), Some(Event::MessageError));

    let close_frame = giop::encode_message(
        Version::V1_0,
        ByteOrder::Little,
        giop::MSG_CLOSE_CONNECTION,
        |_| {},
        |_| {},
    );
    conn.handle_input(&close_frame).unwrap();
    assert_eq!(conn.poll_event(), Some(Event::PeerClosed));

    conn.handle_input(&[]).unwrap();
    assert_eq!(conn.poll_event(), Some(Event::PeerClosed));
}

// ---- giop_fixtures.json: the live-cppTango-proven message goldens --------

// Both message fixtures were oracled at request_id 42 (`gen_rust.exs`); reach
// that id on a fresh connection by submitting (and discarding) 41 filler
// requests first, so the pending-request check accepts the golden reply.
fn connection_primed_to_request_id_42() -> ClientConnection {
    let mut conn = ClientConnection::new(Version::V1_0);
    let mut id = 0;
    for _ in 0..42 {
        id = conn.submit_request(b"sys/tg_test/1", "probe", &[]);
    }
    assert_eq!(id, 42);
    conn.poll_transmit(); // drain the 42 queued requests
    conn
}

#[test]
fn giop_fixture_reply_ok_empty_reproduces_the_cpptango_oracle() {
    let mut conn = connection_primed_to_request_id_42();
    conn.handle_input(&message_fixture("reply/ok_empty_1_0"))
        .expect("ok_empty_1_0");

    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            assert_eq!(reply.request_id, 42);
            assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
            assert!(reply.body_reader().at_end(), "empty body");
        }
        other => panic!("expected Reply, got {other:?}"),
    }
}

#[test]
fn giop_fixture_reply_ok_double_reproduces_the_cpptango_oracle() {
    let mut conn = connection_primed_to_request_id_42();
    conn.handle_input(&message_fixture("reply/ok_double_1_0"))
        .expect("ok_double_1_0");

    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            assert_eq!(reply.request_id, 42);
            let mut r = reply.body_reader();
            assert_eq!(f64::cdr_decode(&mut r).unwrap(), 2.5);
            assert!(r.at_end());
        }
        other => panic!("expected Reply, got {other:?}"),
    }
}

// ---- fragmentation ---------------------------------------------------------

#[test]
fn fragmented_reply_reassembles_across_multiple_handle_input_calls() {
    let mut conn = ClientConnection::new(Version::V1_2);
    let id = conn.submit_request(b"sys/tg_test/1", "read_attribute", &[]);
    conn.poll_transmit();

    let payload: Vec<i32> = (0..2000).collect();
    let logical = giop::encode_reply(
        Version::V1_2,
        ByteOrder::Little,
        id,
        giop::NO_EXCEPTION,
        |w| payload.cdr_encode(w),
    );
    let frames = tango_giop::fragment::fragment_message(&logical, 256).expect("fragmentable");
    assert!(frames.len() > 1, "payload should need multiple frames");

    for (i, frame) in frames.iter().enumerate() {
        conn.handle_input(frame).unwrap();
        if i + 1 < frames.len() {
            assert_eq!(conn.poll_event(), None, "incomplete after frame {i}");
        }
    }

    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            assert_eq!(reply.request_id, id);
            let mut r = reply.body_reader();
            assert_eq!(Vec::<i32>::cdr_decode(&mut r).unwrap(), payload);
            assert!(r.at_end());
        }
        other => panic!("expected Reply, got {other:?}"),
    }
}

#[test]
fn fragments_can_arrive_split_across_handle_input_boundaries() {
    // Same as above, but each wire frame is itself split into two
    // `handle_input` calls — proving the inbuf byte-buffering and the
    // fragment reassembly compose correctly.
    let mut conn = ClientConnection::new(Version::V1_2);
    let id = conn.submit_request(b"sys/tg_test/1", "read_attribute", &[]);
    conn.poll_transmit();

    let payload: Vec<i32> = (0..2000).collect();
    let logical = giop::encode_reply(
        Version::V1_2,
        ByteOrder::Little,
        id,
        giop::NO_EXCEPTION,
        |w| payload.cdr_encode(w),
    );
    let frames = tango_giop::fragment::fragment_message(&logical, 256).expect("fragmentable");
    assert!(frames.len() > 1);

    for frame in &frames {
        let mid = frame.len() / 2;
        conn.handle_input(&frame[..mid]).unwrap();
        conn.handle_input(&frame[mid..]).unwrap();
    }

    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            let mut r = reply.body_reader();
            assert_eq!(Vec::<i32>::cdr_decode(&mut r).unwrap(), payload);
        }
        other => panic!("expected Reply, got {other:?}"),
    }
}
