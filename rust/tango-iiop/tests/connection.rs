//! `ClientConnection` conformance: request framing, reply matching, partial-read
//! buffering, fragmentation, and the non-Reply message shapes a peer can send.
use tango_cdr::{ByteOrder, Cdr};
use tango_giop::giop::{self, Version};
use tango_iiop::connection::{ClientConnection, ConnectionError, Event};

// GIOP 1.0, little-endian Reply: empty service contexts, request ID, NO_EXCEPTION.
fn success_reply(request_id: u32, body: &[u8]) -> Vec<u8> {
    let mut msg = b"GIOP\x01\x00\x01\x01".to_vec();
    msg.extend((12 + body.len() as u32).to_le_bytes());
    msg.extend(0u32.to_le_bytes());
    msg.extend(request_id.to_le_bytes());
    msg.extend(0u32.to_le_bytes());
    msg.extend_from_slice(body);
    msg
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
    // An independently laid-out big-endian GIOP 1.0 Request: request ID 123456,
    // response expected, key "dev", op "ping", no service contexts or principal.
    let frame = b"GIOP\x01\x00\x00\x00\x00\x00\x00\x24\
                  \x00\x00\x00\x00\x00\x01\xe2\x40\x01\x00\x00\x00\
                  \x00\x00\x00\x03dev\x00\x00\x00\x00\x05ping\x00\x00\x00\x00\
                  \x00\x00\x00\x00";
    let request_id = 123_456;

    let mut conn = ClientConnection::new(Version::V1_0);
    assert_eq!(conn.submit_raw_request(frame.to_vec()).unwrap(), request_id);
    assert_eq!(conn.poll_transmit(), Some(frame.to_vec()));

    let msg = success_reply(request_id, &[]);
    conn.handle_input(&msg).unwrap();
    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            assert_eq!(reply.request_id, request_id);
            assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
            assert_eq!(reply.message, msg);
            assert!(reply.body_reader().at_end());
        }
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

#[test]
fn reply_body_reader_decodes_a_double_at_message_offset_24() {
    let mut conn = ClientConnection::new(Version::V1_0);
    let id = conn.submit_request(b"sys/tg_test/1", "probe", &[]);
    conn.poll_transmit();

    let value = -12.75_f64;
    conn.handle_input(&success_reply(id, &value.to_le_bytes()))
        .unwrap();
    match conn.poll_event() {
        Some(Event::Reply(reply)) => {
            assert_eq!(reply.request_id, id);
            let mut r = reply.body_reader();
            assert_eq!(f64::cdr_decode(&mut r).unwrap(), value);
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
