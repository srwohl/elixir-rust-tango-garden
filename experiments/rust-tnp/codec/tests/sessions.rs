use tango_tnp::{
    decode_frame, ClientError, ClientEvent, ClientSession, CommandSupport, Fault, Frame,
    Invocation, Kind, Operation, Reply, Router, ServerAction, ServerSession,
};

const SERVER: &str = "QuicDemo/1";
const DEVICE: &str = "sys/quic/1";
const SECOND_DEVICE: &str = "sys/quic/2";
const SETTINGS: &[&str] = &[
    "negotiation=1",
    "version=1",
    "encoding=cdr",
    "byte_order=little",
];

// Literal frames from spec/vectors/request-ping-quic-lab.json and the Elixir
// TNP conformance test. The envelope is big-endian, the CDR little-endian.
const PING: &[u8] = b"\0\0\0\x28\x05\0\0\0\0\0\0\x02\
    \x0b\0\0\0sys/quic/1\0\0\x05\0\0\0ping\0\0\0\0\0\0\0\0";
const PONG: &[u8] = b"\0\0\0\x08\x06\0\0\0\0\0\0\x02";
const GET_NAME: &[u8] = b"\0\0\0\x2c\x05\0\0\0\0\0\0\x02\
    \x0b\0\0\0sys/quic/1\0\0\x0a\0\0\0_get_name\0\0\0\0\0\0\0";
const NAME_REPLY: &[u8] = b"\0\0\0\x17\x06\0\0\0\0\0\0\x02\x0b\0\0\0sys/quic/1\0";
const INCREMENT: &[u8] = b"\0\0\0\x44\x05\0\0\0\x11\x22\x33\x44\
    \x0b\0\0\0sys/quic/1\0\0\x0e\0\0\0command_inout\0\0\0\0\0\0\0\
    \x0a\0\0\0Increment\0\0\0\0\0\0\0";
const SIGNED_REPLY: &[u8] = b"\0\0\0\x68\x06\0\0\0\x11\x22\x33\x44\
    \x15\0\0\0\x50\0\0\0\x01\0\0\0\x1e\0\0\0IDL:Tango/DevVarLongArray:1.0\0\0\0\
    \x10\0\0\0DevVarLongArray\0\x13\0\0\0\x0c\0\0\0\x01\0\0\0\x03\0\0\0\0\0\0\0\
    \x01\0\0\0\xd7\xff\xff\xff";

struct Devices;

impl Router for Devices {
    fn hosts(&self, name: &str) -> bool {
        matches!(name, DEVICE | SECOND_DEVICE)
    }

    fn command_support(&self, _: &str, name: &str) -> CommandSupport {
        match name {
            "Missing" => CommandSupport::Unknown,
            "RequiresArg" => CommandSupport::Unsupported,
            // Deliberately advertise the built-ins as supported too.
            _ => CommandSupport::VoidToLongArray,
        }
    }
}

fn literal(bytes: &[u8]) -> Frame<&[u8]> {
    let (frame, remaining) = decode_frame(bytes).unwrap().unwrap();
    assert!(remaining.is_empty());
    frame
}

fn record(entries: &[&str]) -> Vec<u8> {
    let mut bytes = (entries.len() as u16).to_be_bytes().to_vec();
    for entry in entries {
        bytes.extend_from_slice(&(entry.len() as u16).to_be_bytes());
        bytes.extend_from_slice(entry.as_bytes());
    }
    bytes
}

fn record_frame(kind: Kind, id: u32, entries: &[&str]) -> Frame {
    Frame::new(kind, id, record(entries)).unwrap()
}

fn welcome(server: &str) -> Frame {
    let entry = format!("server={server}");
    let mut entries = vec!["max_frame=65536", &entry, "future=one=two", "future=three"];
    entries.extend_from_slice(SETTINGS);
    record_frame(Kind::Welcome, 0, &entries)
}

fn responded(action: ServerAction) -> Frame {
    match action {
        ServerAction::Respond(frame) => frame,
        ServerAction::Invoke(_) => panic!("expected a response without dispatch"),
    }
}

fn invoked(action: ServerAction) -> Invocation {
    match action {
        ServerAction::Invoke(invocation) => invocation,
        ServerAction::Respond(frame) => panic!("expected dispatch, got {frame:?}"),
    }
}

fn assert_fault(action: ServerAction, id: u32, fault: Fault) {
    let frame = responded(action);
    assert_eq!((frame.kind(), frame.id()), (Kind::Fault, id));
    assert_eq!(frame.payload(), record(&[&format!("reason={fault}")]));
}

fn client_opened() -> ClientSession {
    let mut client = ClientSession::new(SERVER).unwrap();
    client.hello().unwrap();
    assert!(matches!(
        client.receive(&welcome("quicdemo/1")),
        Ok(ClientEvent::Welcome)
    ));
    let open = client.open(DEVICE).unwrap();
    let reply = record_frame(Kind::Opened, open.id(), &["device=sys/quic/1"]);
    assert!(matches!(client.receive(&reply), Ok(ClientEvent::Opened)));
    client
}

fn server_opened() -> ServerSession {
    let mut server = ServerSession::new(SERVER).unwrap();
    let hello = record_frame(Kind::Hello, 0, SETTINGS);
    assert_eq!(
        responded(server.handle(&hello, &Devices)).kind(),
        Kind::Welcome
    );
    let open = record_frame(Kind::Open, 1, &["device=sys/quic/1"]);
    assert_eq!(
        responded(server.handle(&open, &Devices)).kind(),
        Kind::Opened
    );
    server
}

#[test]
fn ping_and_signed_command_match_independent_wire_vectors() {
    let mut client = client_opened();
    let mut server = server_opened();

    assert_eq!(client.request(Operation::Ping).unwrap().encode(), PING);
    let ping = invoked(server.handle(&literal(PING), &Devices));
    assert_eq!(
        (ping.id(), ping.target(), ping.operation()),
        (2, DEVICE, &Operation::Ping)
    );
    assert_eq!(ping.respond(Ok(Reply::Empty)).encode(), PONG);
    assert!(matches!(
        client.receive(&literal(PONG)),
        Ok(ClientEvent::Reply(Reply::Empty))
    ));

    let op = Operation::Command("Increment".into());
    let outgoing = client.request(op.clone()).unwrap();
    let incoming = literal(INCREMENT);
    assert_eq!(
        (outgoing.kind(), outgoing.payload()),
        (Kind::Request, incoming.payload())
    );
    let command = invoked(server.handle(&incoming, &Devices));
    assert_eq!(
        (command.id(), command.target(), command.operation()),
        (0x1122_3344, DEVICE, &op)
    );
    assert_eq!(command.respond(Ok(Reply::Long(-41))).encode(), SIGNED_REPLY);

    // The reference uses a deliberately nontrivial ID; the client allocates its own.
    let signed = literal(SIGNED_REPLY);
    let reply = Frame::new(Kind::Reply, outgoing.id(), signed.payload()).unwrap();
    assert!(matches!(
        client.receive(&reply),
        Ok(ClientEvent::Reply(Reply::Long(-41)))
    ));
}

#[test]
fn client_and_server_agree_on_handshake_and_literal_device_name_frames() {
    let mut client = ClientSession::new("quicdemo/1").unwrap();
    let mut server = ServerSession::new(SERVER).unwrap();
    let hello = client.hello().unwrap();
    let welcome = responded(server.handle(&hello, &Devices));
    assert_eq!(client.receive(&welcome), Ok(ClientEvent::Welcome));
    let open = client.open(DEVICE).unwrap();
    let opened = responded(server.handle(&open, &Devices));
    assert_eq!(client.receive(&opened), Ok(ClientEvent::Opened));

    assert_eq!(
        client.request(Operation::GetName).unwrap().encode(),
        GET_NAME
    );
    let request = invoked(server.handle(&literal(GET_NAME), &Devices));
    assert_eq!(request.operation(), &Operation::GetName);
    assert_eq!(
        request.respond(Ok(Reply::Text(DEVICE.into()))).encode(),
        NAME_REPLY
    );
    assert_eq!(
        client.receive(&literal(NAME_REPLY)),
        Ok(ClientEvent::Reply(Reply::Text(DEVICE.into())))
    );
}

#[test]
fn client_requires_exact_welcome_settings_and_frame_limit() {
    let base = [
        "server=QuicDemo/1",
        "max_frame=65536",
        "negotiation=1",
        "version=1",
        "encoding=cdr",
        "byte_order=little",
    ];
    for (index, bad_field) in [
        (1, "max_frame=65535"),
        (2, "negotiation=2"),
        (3, "version=2"),
        (4, "encoding=json"),
        (5, "byte_order=big"),
    ] {
        let mut client = ClientSession::new(SERVER).unwrap();
        client.hello().unwrap();
        let mut entries = base;
        entries[index] = bad_field;
        assert_eq!(
            client.receive(&record_frame(Kind::Welcome, 0, &entries)),
            Err(ClientError::InvalidPeer(Fault::Unsupported))
        );
        assert_closed(&mut client);
    }
}

#[test]
fn maximum_status_string_fits_but_oversized_results_fault() {
    let mut client = client_opened();
    let mut server = server_opened();
    let max = "s".repeat(65_523); // 65528 payload bytes less CDR length and NUL
    let status = client.request(Operation::GetStatus).unwrap();
    let reply = invoked(server.handle(&status, &Devices)).respond(Ok(Reply::Text(max.clone())));
    assert_eq!(&reply.encode()[..4], &[0, 1, 0, 0]);
    assert_eq!(
        client.receive(&reply),
        Ok(ClientEvent::Reply(Reply::Text(max)))
    );

    let status = client.request(Operation::GetStatus).unwrap();
    let reply =
        invoked(server.handle(&status, &Devices)).respond(Ok(Reply::Text("s".repeat(65_524))));
    assert_eq!(
        client.receive(&reply),
        Ok(ClientEvent::Fault(Fault::Unsupported))
    );
}

#[test]
fn server_faults_leave_the_previous_phase_intact() {
    let mut server = ServerSession::new(SERVER).unwrap();
    let hello = record_frame(Kind::Hello, 0, SETTINGS);
    let open = record_frame(Kind::Open, 1, &["device=sys/quic/1"]);
    let ping = literal(PING);
    let incompatible = record_frame(
        Kind::Hello,
        0,
        &[
            "negotiation=1",
            "version=2",
            "encoding=cdr",
            "byte_order=little",
        ],
    );
    assert_fault(
        server.handle(&incompatible, &Devices),
        0,
        Fault::Unsupported,
    );
    assert_fault(server.handle(&open, &Devices), 1, Fault::Malformed);
    assert_eq!(
        responded(server.handle(&hello, &Devices)).kind(),
        Kind::Welcome
    );

    let bad_open = record_frame(Kind::Open, 1, &["device=sys/quic/3"]);
    assert_fault(
        server.handle(&bad_open, &Devices),
        1,
        Fault::DeviceNotHosted,
    );
    assert_fault(server.handle(&ping, &Devices), 2, Fault::Malformed);
    let opened = responded(server.handle(&open, &Devices));
    assert_eq!(
        (opened.kind(), opened.id(), opened.payload()),
        (Kind::Opened, 1, open.payload())
    );

    assert_fault(
        server.handle(&bad_open, &Devices),
        1,
        Fault::DeviceNotHosted,
    );
    assert_fault(server.handle(&literal(PONG), &Devices), 2, Fault::Malformed);
    assert_eq!(
        invoked(server.handle(&ping, &Devices))
            .respond(Ok(Reply::Empty))
            .encode(),
        PONG
    );
}

#[test]
fn server_rejects_malformed_records_before_negotiating_or_opening() {
    let mut server = ServerSession::new(SERVER).unwrap();
    let mut duplicate = SETTINGS.to_vec();
    duplicate.push("version=1");
    let mut trailing = record(SETTINGS);
    trailing.push(0);
    for payload in [
        record(&duplicate),
        record(&SETTINGS[..3]),
        trailing,
        b"\0\x01\0\x02x".to_vec(),
        b"\0\x01\0\x03x=\xff".to_vec(),
    ] {
        let frame = Frame::new(Kind::Hello, 0, payload).unwrap();
        assert_fault(server.handle(&frame, &Devices), 0, Fault::Malformed);
    }
    let hello = record_frame(Kind::Hello, 0, SETTINGS);
    assert_eq!(
        responded(server.handle(&hello, &Devices)).kind(),
        Kind::Welcome
    );
    for entries in [&["device="][..], &["device=sys/quic/1\0"], &["=sys/quic/1"]] {
        let open = record_frame(Kind::Open, 1, entries);
        assert_fault(server.handle(&open, &Devices), 1, Fault::Malformed);
    }
    assert_fault(server.handle(&literal(PING), &Devices), 2, Fault::Malformed);
}

#[test]
fn request_routes_by_its_explicit_hosted_target_not_the_open_target() {
    let mut server = server_opened();
    let mut payload = literal(PING).payload().to_vec();
    payload[4..14].copy_from_slice(SECOND_DEVICE.as_bytes());
    let request = Frame::new(Kind::Request, 7, payload.as_slice()).unwrap();
    let invocation = invoked(server.handle(&request, &Devices));
    assert_eq!(
        (invocation.id(), invocation.target(), invocation.operation()),
        (7, SECOND_DEVICE, &Operation::Ping)
    );

    payload[4..14].copy_from_slice(b"sys/quic/3");
    let request = Frame::new(Kind::Request, 8, payload).unwrap();
    assert_fault(server.handle(&request, &Devices), 8, Fault::DeviceNotHosted);
}

fn command_frame(name: &str) -> Frame {
    // Keep the literal target, operation name and empty context sequence.
    let mut payload = INCREMENT[12..52].to_vec();
    payload.extend_from_slice(&(name.len() as u32 + 1).to_le_bytes());
    payload.extend_from_slice(name.as_bytes());
    payload.push(0);
    payload.resize((payload.len() + 3) & !3, 0);
    payload.extend_from_slice(&0_u32.to_le_bytes()); // tk_null / DevVoid
    Frame::new(Kind::Request, 9, payload).unwrap()
}

#[test]
fn invalid_or_unsupported_requests_never_dispatch() {
    let mut server = server_opened();
    let ping = literal(PING);
    let command = literal(INCREMENT);
    let id = ping.id();
    for (offset, byte, fault) in [
        (0, 0, Fault::Malformed),     // zero CDR string length
        (4, 0xff, Fault::Malformed),  // invalid UTF-8
        (5, 0, Fault::Malformed),     // embedded NUL
        (14, b'x', Fault::Malformed), // missing terminator
        (28, 1, Fault::Unsupported),  // nonempty contexts
    ] {
        let mut payload = ping.payload().to_vec();
        payload[offset] = byte;
        let request = Frame::new(Kind::Request, id, payload).unwrap();
        assert_fault(server.handle(&request, &Devices), id, fault);
    }
    for payload in [&ping.payload()[..31], &[ping.payload(), &[0]].concat()] {
        let request = Frame::new(Kind::Request, id, payload).unwrap();
        assert_fault(server.handle(&request, &Devices), id, Fault::Malformed);
    }
    let mut unknown = ping.payload().to_vec();
    unknown[20..24].copy_from_slice(b"noop");
    let request = Frame::new(Kind::Request, id, unknown).unwrap();
    assert_fault(
        server.handle(&request, &Devices),
        id,
        Fault::UnknownOperation,
    );

    let mut nonvoid = command.payload().to_vec();
    nonvoid[56] = 3; // tk_long instead of tk_null
    let request = Frame::new(Kind::Request, id, nonvoid).unwrap();
    assert_fault(server.handle(&request, &Devices), id, Fault::Unsupported);
    for (name, fault) in [
        ("RequiresArg", Fault::Unsupported),
        ("Missing", Fault::UnknownOperation),
        ("iNiT", Fault::UnknownOperation),
        ("sTaTe", Fault::UnknownOperation),
        ("StAtUs", Fault::UnknownOperation),
    ] {
        let request = command_frame(name);
        assert_fault(server.handle(&request, &Devices), request.id(), fault);
    }
    assert_eq!(
        invoked(server.handle(&command, &Devices)).operation(),
        &Operation::Command("Increment".into())
    );
}

#[test]
fn client_valid_faults_allow_retry_without_advancing_phase() {
    let mut client = ClientSession::new(SERVER).unwrap();
    assert!(matches!(client.open(DEVICE), Err(ClientError::WrongPhase)));
    assert!(matches!(
        client.request(Operation::Ping),
        Err(ClientError::WrongPhase)
    ));
    client.hello().unwrap();
    assert!(matches!(client.hello(), Err(ClientError::Busy)));
    let fault = record_frame(Kind::Fault, 0, &["reason=Unsupported"]);
    assert!(matches!(
        client.receive(&fault),
        Ok(ClientEvent::Fault(Fault::Unsupported))
    ));
    assert!(matches!(client.open(DEVICE), Err(ClientError::WrongPhase)));
    client.hello().unwrap();
    assert!(matches!(
        client.receive(&welcome(SERVER)),
        Ok(ClientEvent::Welcome)
    ));

    assert!(matches!(
        client.open("sys/quic/1\0"),
        Err(ClientError::InvalidLocal(Fault::Malformed))
    ));
    let open = client.open(DEVICE).unwrap();
    let fault = record_frame(Kind::Fault, open.id(), &["reason=DeviceNotHosted"]);
    assert!(matches!(
        client.receive(&fault),
        Ok(ClientEvent::Fault(Fault::DeviceNotHosted))
    ));
    assert!(matches!(
        client.request(Operation::Ping),
        Err(ClientError::WrongPhase)
    ));
    let open = client.open(DEVICE).unwrap();
    let opened = record_frame(Kind::Opened, open.id(), &["device=sys/quic/1"]);
    assert!(matches!(client.receive(&opened), Ok(ClientEvent::Opened)));

    let request = client
        .request(Operation::Command("Increment".into()))
        .unwrap();
    assert!(matches!(
        client.request(Operation::Ping),
        Err(ClientError::Busy)
    ));
    let fault = record_frame(Kind::Fault, request.id(), &["reason=API_Overflow"]);
    assert!(
        matches!(client.receive(&fault), Ok(ClientEvent::Fault(Fault::Application(reason))) if reason == "API_Overflow")
    );
    let ping = client.request(Operation::Ping).unwrap();
    let reply = Frame::new(Kind::Reply, ping.id(), &[][..]).unwrap();
    assert!(matches!(
        client.receive(&reply),
        Ok(ClientEvent::Reply(Reply::Empty))
    ));
}

fn assert_closed(client: &mut ClientSession) {
    assert!(matches!(client.hello(), Err(ClientError::Closed)));
    assert!(matches!(
        client.receive(&welcome(SERVER)),
        Err(ClientError::Closed)
    ));
}

#[test]
fn client_checks_server_and_device_identity_and_closes_on_mismatch() {
    let mut client = ClientSession::new(SERVER).unwrap();
    client.hello().unwrap();
    assert!(matches!(
        client.receive(&welcome("different/1")),
        Err(ClientError::IdentityMismatch(_))
    ));
    assert_closed(&mut client);

    let mut client = ClientSession::new(SERVER).unwrap();
    client.hello().unwrap();
    assert!(matches!(
        client.receive(&welcome(SERVER)),
        Ok(ClientEvent::Welcome)
    ));
    let open = client.open(DEVICE).unwrap();
    let opened = record_frame(Kind::Opened, open.id(), &["device=sys/quic/2"]);
    assert!(matches!(
        client.receive(&opened),
        Err(ClientError::IdentityMismatch(_))
    ));
    assert_closed(&mut client);

    let mut client = client_opened();
    let request = client.request(Operation::GetName).unwrap();
    let reply = Frame::new(Kind::Reply, request.id(), b"\x0b\0\0\0sys/quic/2\0").unwrap();
    assert!(matches!(
        client.receive(&reply),
        Err(ClientError::IdentityMismatch(_))
    ));
    assert_closed(&mut client);
}

#[test]
fn invalid_peer_responses_close_the_client_session() {
    for reply in [
        Frame::new(Kind::Reply, 3, Vec::new()).unwrap(),
        record_frame(Kind::Opened, 2, &["device=sys/quic/1"]),
    ] {
        let mut client = client_opened();
        assert_eq!(client.request(Operation::Ping).unwrap().id(), 2);
        assert!(matches!(
            client.receive(&reply),
            Err(ClientError::UnexpectedResponse)
        ));
        assert_closed(&mut client);
    }

    let mut client = client_opened();
    let request = client.request(Operation::Ping).unwrap();
    let fault = record_frame(
        Kind::Fault,
        request.id(),
        &["reason=DeviceError", "reason=Unsupported"],
    );
    assert!(matches!(
        client.receive(&fault),
        Err(ClientError::InvalidPeer(Fault::Malformed))
    ));
    assert_closed(&mut client);
}

#[test]
fn client_rejects_corrupt_nested_typecodes_and_truncated_values() {
    let signed = literal(SIGNED_REPLY);
    let cases = [
        (72, 13, Fault::Malformed),  // nested encapsulation exceeds its alias
        (76, 2, Fault::Malformed),   // invalid nested byte order
        (80, 5, Fault::Unsupported), // sequence element is not tk_long
        (84, 1, Fault::Unsupported), // bounded sequence
        (88, 2, Fault::Unsupported), // not a one-element value
    ]
    .into_iter()
    .map(|(offset, replacement, expected)| {
        let mut payload = signed.payload().to_vec();
        payload[offset] = replacement;
        (payload, expected)
    });
    let truncated = signed.payload()[..95].to_vec(); // missing the last byte of the long
    for (payload, expected) in cases.chain([(truncated, Fault::Malformed)]) {
        let mut client = client_opened();
        let request = client
            .request(Operation::Command("Increment".into()))
            .unwrap();
        let reply = Frame::new(Kind::Reply, request.id(), payload).unwrap();
        assert!(
            matches!(client.receive(&reply), Err(ClientError::InvalidPeer(fault)) if fault == expected),
            "payload: {:02x?}",
            reply.payload()
        );
        assert_closed(&mut client);
    }
}
