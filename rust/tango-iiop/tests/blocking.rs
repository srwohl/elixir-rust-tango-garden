//! `TcpChannel` proven over a real OS socket (loopback): the one thing the
//! `connection.rs` unit tests cannot exercise, since they never touch I/O.
//! `TANGO_LIVE_HOST`-gated tests against an actual cppTango peer are future
//! work (docs/17 T9); this is deterministic and needs no live Tango.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use tango_cdr::{ByteOrder, Cdr};
use tango_giop::giop::{self, Version};
use tango_iiop::blocking::{InvokeError, TcpChannel};

/// Read one complete GIOP message off `stream` (header first, then the body
/// length it names), tolerating short reads the way a real socket delivers
/// them.
fn read_full_message(stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if buf.len() >= giop::MSG_HEADER_SIZE {
            let header = giop::parse_message_header(&buf).expect("valid header");
            let total = giop::MSG_HEADER_SIZE + header.size as usize;
            if buf.len() >= total {
                buf.truncate(total);
                return buf;
            }
        }
        let n = stream.read(&mut chunk).expect("read");
        assert!(n > 0, "peer closed before sending a full message");
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[test]
fn invoke_round_trips_over_a_loopback_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_full_message(&mut stream);
        let parsed = giop::parse_request(&request).expect("parse_request");
        assert_eq!(parsed.object_key, b"sys/tg_test/1");
        assert_eq!(parsed.operation, "state");

        let reply = giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            parsed.request_id,
            giop::NO_EXCEPTION,
            |w| 5i32.cdr_encode(w), // an arbitrary DevState ordinal
        );
        stream.write_all(&reply).unwrap();
    });

    let mut channel = TcpChannel::connect("127.0.0.1", port, Version::V1_0).unwrap();
    let reply = channel
        .invoke(b"sys/tg_test/1", "state", &[])
        .expect("invoke");

    assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
    let mut r = reply.body_reader();
    assert_eq!(i32::cdr_decode(&mut r).unwrap(), 5);
    assert!(r.at_end());

    server.join().unwrap();
}

#[test]
fn invoke_reports_peer_closed_when_the_server_hangs_up_without_replying() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _request = read_full_message(&mut stream);
        // Drop the stream without replying.
    });

    let mut channel = TcpChannel::connect("127.0.0.1", port, Version::V1_0).unwrap();
    let err = channel
        .invoke(b"sys/tg_test/1", "state", &[])
        .expect_err("no reply should surface as an error");
    assert!(matches!(err, InvokeError::PeerClosed));

    server.join().unwrap();
}
