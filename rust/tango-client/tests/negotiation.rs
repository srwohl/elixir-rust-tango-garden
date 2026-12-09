#![cfg(feature = "giop-quic")]

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, SanType};
use tango_cdr::{ByteOrder, Cdr};
use tango_client::{
    Database, DbError, DeviceProxy, FallbackPolicy, InvokeError, NegotiationError,
    SelectedTransport,
};
use tango_giop::{giop, quic::ALPN};
use tango_iiop::ior::Ior;
use tango_quic::{CertificateDer, Listener, PrivateKeyDer};
use tango_types::generated::{DevError, DevFailed, DevVarLongStringArray, ErrSeverity, TangoAny};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::{sleep, timeout, Instant};

const ALIAS: &str = "test-alias";
const NAME: &str = "sys/test/1";
const KEY: &[u8] = b"key";
const TEST_TIMEOUT: Duration = Duration::from_secs(8);

async fn tcp_listener() -> TcpListener {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap()
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let mut frame = vec![0; giop::MSG_HEADER_SIZE];
    stream.read_exact(&mut frame).await.unwrap();
    let header = giop::parse_message_header(&frame).unwrap();
    frame.resize(giop::MSG_HEADER_SIZE + header.size as usize, 0);
    stream
        .read_exact(&mut frame[giop::MSG_HEADER_SIZE..])
        .await
        .unwrap();
    frame
}

async fn expect_db_command(stream: &mut TcpStream, command: &str, argin: TangoAny) -> u32 {
    let frame = read_frame(stream).await;
    let request = giop::parse_request(&frame).unwrap();
    assert_eq!(request.object_key, b"database");
    assert_eq!(request.operation, "command_inout_4");
    let mut reader = request.body_reader(&frame);
    assert_eq!(reader.string().unwrap(), command);
    assert_eq!(TangoAny::cdr_decode(&mut reader).unwrap(), argin);
    request.request_id
}

async fn db_reply(stream: &mut TcpStream, id: u32, any: TangoAny) {
    let reply = giop::encode_reply(
        giop::Version::V1_0,
        ByteOrder::Little,
        id,
        giop::NO_EXCEPTION,
        |w| any.cdr_encode(w),
    );
    stream.write_all(&reply).await.unwrap();
}

async fn db_dev_failed(stream: &mut TcpStream, id: u32, errors: Vec<DevError>) {
    let reply = giop::encode_reply(
        giop::Version::V1_0,
        ByteOrder::Little,
        id,
        giop::USER_EXCEPTION,
        |w| {
            w.string("IDL:Tango/DevFailed:1.0");
            DevFailed { errors }.cdr_encode(w);
        },
    );
    stream.write_all(&reply).await.unwrap();
}

fn command_not_found() -> DevError {
    DevError {
        reason: "API_CommandNotFound".into(),
        severity: ErrSeverity::ERR,
        desc: "Command DbImportDeviceEndpoints not found".into(),
        origin: "CORBA::Any *Tango::DeviceClass::command_handler(DeviceImpl *, const std::string &, const CORBA::Any &)".into(),
    }
}

async fn lookup(
    mut lines: Vec<String>,
    policy: FallbackPolicy,
    roots: impl IntoIterator<Item = CertificateDer<'static>>,
) -> Result<(DeviceProxy, SelectedTransport), NegotiationError> {
    lines.extend(
        [
            "negotiation=1",
            "device=sys/test/1",
            "exported=1",
            "server=Test/1",
            "host=localhost",
            "pid=42",
            "class=Test",
            "version=5",
        ]
        .map(str::to_string),
    );
    lookup_with(policy, roots, async move |stream, id| {
        db_reply(stream, id, TangoAny::DevVarStringArray(lines)).await;
    })
    .await
}

async fn lookup_with(
    policy: FallbackPolicy,
    roots: impl IntoIterator<Item = CertificateDer<'static>>,
    respond: impl AsyncFnOnce(&mut TcpStream, u32),
) -> Result<(DeviceProxy, SelectedTransport), NegotiationError> {
    let listener = tcp_listener().await;
    let db = Database::from_corbaloc("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
    let db_server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut expected = vec![
            "negotiation=1",
            "device=test-alias",
            "client_host=localhost",
            "accept=giop+quic",
        ];
        if policy == FallbackPolicy::AllowPlaintext {
            expected.push("accept=giop+iiop");
        }
        let id = expect_db_command(
            &mut stream,
            "DbImportDeviceEndpoints",
            TangoAny::DevVarStringArray(expected.into_iter().map(str::to_string).collect()),
        )
        .await;
        respond(&mut stream, id).await;
        stream
    };
    let (mut stream, result) = timeout(TEST_TIMEOUT, async {
        tokio::join!(
            db_server,
            DeviceProxy::connect_negotiated(&db, ALIAS, roots, policy)
        )
    })
    .await
    .expect("negotiated lookup exceeded the test deadline");
    tokio::join!(
        async {
            if let Ok(read) = timeout(Duration::from_millis(50), stream.read(&mut [0])).await {
                assert_eq!(read.unwrap(), 0, "unexpected follow-up Database RPC");
            }
        },
        async {
            assert!(
                timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "unexpected second Database connection"
            );
        }
    );
    result
}

async fn answer_legacy_import(stream: &mut TcpStream, device: &str, ior: String) {
    let id = expect_db_command(stream, "DbImportDevice", TangoAny::DevString(ALIAS.into())).await;
    db_reply(
        stream,
        id,
        TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, 42],
            svalue: vec![
                device.into(),
                ior,
                "5".into(),
                "Test/1".into(),
                "localhost".into(),
                "Test".into(),
            ],
        }),
    )
    .await;
}

fn ior(tcp: &TcpListener, host: &str) -> String {
    Ior::build(
        "IDL:Tango/Device_5:1.0",
        host,
        tcp.local_addr().unwrap().port(),
        KEY.to_vec(),
    )
    .encode()
}

fn ior_offer(tcp: &TcpListener, host: &str) -> String {
    format!("endpoint={}", ior(tcp, host))
}

fn quic_offer(addr: SocketAddr) -> String {
    format!("endpoint=giop+quic://{addr}?v=1&scope=host&key=a2V5")
}

fn quic_listener() -> (Listener, CertificateDer<'static>) {
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let mut leaf_params = CertificateParams::default();
    leaf_params.subject_alt_names = vec![SanType::IpAddress(Ipv4Addr::LOCALHOST.into())];
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();
    let listener = Listener::bind(
        (Ipv4Addr::LOCALHOST, 0).into(),
        ALPN,
        vec![leaf.der().clone()],
        PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
    )
    .unwrap();
    (listener, ca.der().clone())
}

async fn answer_name(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    version: giop::Version,
    name: &str,
) {
    let frame = read_frame(stream).await;
    let request = giop::parse_request(&frame).unwrap();
    assert_eq!(request.header.version, version);
    assert_eq!(request.object_key, KEY);
    assert_eq!(request.operation, "_get_name");
    let reply = giop::encode_reply(
        version,
        ByteOrder::Little,
        request.request_id,
        giop::NO_EXCEPTION,
        |w| w.string(name),
    );
    stream.write_all(&reply).await.unwrap();
}

async fn assert_no_tcp_dial(tcp: &TcpListener) {
    assert!(
        timeout(Duration::from_millis(50), tcp.accept())
            .await
            .is_err(),
        "unexpected device TCP dial"
    );
}

#[tokio::test]
async fn legacy_database_confirms_the_canonical_name_on_the_pinned_connection() {
    for device in [ALIAS, NAME] {
        let tcp = tcp_listener().await;
        let ior = ior(&tcp, "localhost");
        let client = lookup_with(
            FallbackPolicy::AllowPlaintext,
            [],
            async move |stream, id| {
                db_dev_failed(stream, id, vec![command_not_found()]).await;
                answer_legacy_import(stream, device, ior).await;
                if device == ALIAS {
                    let id = expect_db_command(
                        stream,
                        "DbGetAliasDevice",
                        TangoAny::DevString(ALIAS.into()),
                    )
                    .await;
                    db_reply(stream, id, TangoAny::DevString(NAME.into())).await;
                }
            },
        );
        let server = async {
            let (mut stream, _) = tcp.accept().await.unwrap();
            answer_name(&mut stream, giop::Version::V1_0, NAME).await;
            stream
        };
        let (stream, result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
            .await
            .unwrap();
        let (proxy, transport) = result.unwrap();
        assert_eq!(transport, SelectedTransport::Iiop);
        assert_eq!(proxy.name.as_deref(), Some(NAME));
        drop(stream);
        assert!(timeout(TEST_TIMEOUT, proxy.ping()).await.unwrap().is_err());
        assert_no_tcp_dial(&tcp).await;
    }
}

#[tokio::test]
async fn secure_only_returns_the_legacy_error_without_importing() {
    let result = lookup_with(FallbackPolicy::SecureOnly, [], async |stream, id| {
        db_dev_failed(stream, id, vec![command_not_found()]).await;
    })
    .await;
    assert!(
        matches!(result, Err(NegotiationError::Database(error)) if error.is_command_not_found())
    );
}

#[tokio::test]
async fn permission_errors_do_not_trigger_legacy_import_even_in_a_mixed_stack() {
    let denied = DevError {
        reason: "API_ReadOnlyMode".into(),
        desc: "Access denied".into(),
        ..command_not_found()
    };
    for errors in [
        vec![denied.clone()],
        vec![command_not_found(), denied.clone()],
        vec![denied, command_not_found()],
    ] {
        let expected = errors.clone();
        let result = lookup_with(
            FallbackPolicy::AllowPlaintext,
            [],
            async move |stream, id| {
                db_dev_failed(stream, id, errors).await;
            },
        )
        .await;
        assert!(
            matches!(result, Err(NegotiationError::Database(DbError::Invoke(InvokeError::DevFailed(failed)))) if failed.errors == expected)
        );
    }
}

#[tokio::test]
async fn malformed_negotiation_record_does_not_trigger_legacy_import() {
    let tcp = tcp_listener().await;
    let result = lookup(
        vec!["device=duplicate".into(), ior_offer(&tcp, "127.0.0.1")],
        FallbackPolicy::AllowPlaintext,
        [],
    )
    .await;
    assert!(matches!(
        result,
        Err(NegotiationError::Database(DbError::MalformedReply(_)))
    ));
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn negotiation_timeout_does_not_trigger_legacy_import() {
    let result = lookup_with(FallbackPolicy::AllowPlaintext, [], async |_, _| {}).await;
    assert!(matches!(result, Err(NegotiationError::DatabaseTimeout)));
}

#[tokio::test]
async fn legacy_alias_lookup_uses_the_remaining_database_deadline() {
    let tcp = tcp_listener().await;
    let ior = ior(&tcp, "127.0.0.1");
    let result = timeout(
        Duration::from_millis(4500),
        lookup_with(
            FallbackPolicy::AllowPlaintext,
            [],
            async move |stream, id| {
                sleep(Duration::from_secs(2)).await;
                db_dev_failed(stream, id, vec![command_not_found()]).await;
                answer_legacy_import(stream, ALIAS, ior).await;
                expect_db_command(
                    stream,
                    "DbGetAliasDevice",
                    TangoAny::DevString(ALIAS.into()),
                )
                .await;
                // Never answer. Discovery has about one second left, not three.
            },
        ),
    )
    .await
    .expect("legacy lookup restarted the discovery deadline");
    assert!(matches!(result, Err(NegotiationError::DatabaseTimeout)));
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn secure_only_does_not_consider_filtered_or_unsolicited_iors() {
    let tcp = tcp_listener().await;
    let result = lookup(
        vec![
            "filtered=IOR:not-even-hex accept".into(),
            ior_offer(&tcp, "127.0.0.1"),
        ],
        FallbackPolicy::SecureOnly,
        [],
    )
    .await;
    assert!(matches!(result, Err(NegotiationError::NoUsableEndpoint)));
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn malformed_quic_offer_cannot_trigger_plaintext_fallback() {
    let tcp = tcp_listener().await;
    let result = lookup(
        vec![
            ior_offer(&tcp, "127.0.0.1"),
            "endpoint=giop+quic://127.0.0.1:1234?v=1&scope=host&key=a2V5=".into(),
        ],
        FallbackPolicy::AllowPlaintext,
        [],
    )
    .await;
    assert!(matches!(
        result,
        Err(NegotiationError::InvalidQuicEndpoint(_))
    ));
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn untrusted_tls_certificate_cannot_trigger_plaintext_fallback() {
    let tcp = tcp_listener().await;
    let (quic, _) = quic_listener();
    let (_, wrong_root) = quic_listener();
    let deadline = Instant::now() + TEST_TIMEOUT;
    let server = async {
        let incoming = quic.accept().await.unwrap();
        assert!(incoming.open(deadline).await.is_err());
    };
    let client = lookup(
        vec![
            quic_offer(quic.local_addr().unwrap()),
            ior_offer(&tcp, "127.0.0.1"),
        ],
        FallbackPolicy::AllowPlaintext,
        [wrong_root],
    );
    let ((), result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    assert!(
        matches!(result, Err(NegotiationError::QuicConnect(error)) if !error.is_connect_timeout())
    );
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn plaintext_is_used_after_a_quic_handshake_timeout() {
    let tcp = tcp_listener().await;
    let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (_, root) = quic_listener();
    let server = async {
        // Observe the QUIC dial, but never answer it.
        silent.recv(&mut [0; 1500]).await.unwrap();
        let (mut stream, _) = tcp.accept().await.unwrap();
        answer_name(&mut stream, giop::Version::V1_0, NAME).await;
        stream
    };
    let client = lookup(
        vec![
            ior_offer(&tcp, "localhost"),
            quic_offer(silent.local_addr().unwrap()),
        ],
        FallbackPolicy::AllowPlaintext,
        [root],
    );
    let (stream, result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    let (proxy, transport) = result.unwrap();
    assert_eq!(transport, SelectedTransport::Iiop);
    assert_eq!(proxy.name.as_deref(), Some(NAME));
    drop(stream);
    assert!(timeout(TEST_TIMEOUT, proxy.ping()).await.unwrap().is_err());
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn first_quic_offer_wins_over_ior_and_later_quic_offers() {
    let tcp = tcp_listener().await;
    let (quic, root) = quic_listener();
    let server = async {
        let mut stream = quic
            .accept()
            .await
            .unwrap()
            .open(Instant::now() + TEST_TIMEOUT)
            .await
            .unwrap();
        answer_name(&mut stream, giop::Version::V1_2, NAME).await;
        stream
    };
    let client = lookup(
        vec![
            ior_offer(&tcp, "127.0.0.1"),
            quic_offer(quic.local_addr().unwrap()),
            "endpoint=giop+quic:bad".into(),
        ],
        FallbackPolicy::AllowPlaintext,
        [root],
    );
    let (stream, result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    let (proxy, transport) = result.unwrap();
    assert_eq!(transport, SelectedTransport::GiopQuic);
    assert_eq!(proxy.name.as_deref(), Some(NAME));
    quic.close();
    drop(stream);
    assert!(timeout(TEST_TIMEOUT, proxy.ping()).await.unwrap().is_err());
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn quic_identity_mismatch_cannot_trigger_plaintext_fallback() {
    let tcp = tcp_listener().await;
    let (quic, root) = quic_listener();
    let server = async {
        let mut stream = quic
            .accept()
            .await
            .unwrap()
            .open(Instant::now() + TEST_TIMEOUT)
            .await
            .unwrap();
        answer_name(&mut stream, giop::Version::V1_2, ALIAS).await;
        stream
    };
    let client = lookup(
        vec![
            quic_offer(quic.local_addr().unwrap()),
            ior_offer(&tcp, "127.0.0.1"),
        ],
        FallbackPolicy::AllowPlaintext,
        [root],
    );
    let (_stream, result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    assert!(
        matches!(result, Err(NegotiationError::IdentityMismatch { transport: SelectedTransport::GiopQuic, expected, actual }) if expected == NAME && actual == ALIAS)
    );
    assert_no_tcp_dial(&tcp).await;
}

#[tokio::test]
async fn plaintext_also_requires_confirmed_identity_and_loopback() {
    let tcp = tcp_listener().await;
    let result = lookup(
        vec![ior_offer(&tcp, "192.0.2.1")],
        FallbackPolicy::AllowPlaintext,
        [],
    )
    .await;
    assert!(matches!(
        result,
        Err(NegotiationError::UnsupportedIiopProfile { .. })
    ));
    let server = async {
        let (mut stream, _) = tcp.accept().await.unwrap();
        answer_name(&mut stream, giop::Version::V1_0, ALIAS).await;
    };
    let client = lookup(
        vec![ior_offer(&tcp, "127.0.0.1")],
        FallbackPolicy::AllowPlaintext,
        [],
    );
    let ((), result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    assert!(
        matches!(result, Err(NegotiationError::IdentityMismatch { transport: SelectedTransport::Iiop, expected, actual }) if expected == NAME && actual == ALIAS)
    );
}

#[tokio::test]
async fn identity_probe_times_out_and_closes_its_connection() {
    let tcp = tcp_listener().await;
    let server = async {
        let (mut stream, _) = tcp.accept().await.unwrap();
        let frame = read_frame(&mut stream).await;
        let request = giop::parse_request(&frame).unwrap();
        assert_eq!(request.operation, "_get_name");
        // Do not reply. A timed-out confirmation must close the socket.
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
    };
    let client = lookup(
        vec![ior_offer(&tcp, "127.0.0.1")],
        FallbackPolicy::AllowPlaintext,
        [],
    );
    let ((), result) = timeout(TEST_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    assert!(matches!(
        result,
        Err(NegotiationError::IdentityTimeout(SelectedTransport::Iiop))
    ));
}
