#![cfg(feature = "quic")]

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::sync::mpsc;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, SanType};
use tango_quic::{ByteStream, Client, PrivateKeyDer};
use tango_server::attribute::LongAttribute;
use tango_server::device::DeviceImpl;
use tango_server::device_class::{CommandSpec, DeviceClassSpec};
use tango_server::quic::{Limits, Listener};
use tango_server::registry::{DeviceRegistration, DeviceRegistry, DeviceRuntime};
use tango_tnp::{
    decode_frame, frame_size, ClientEvent, ClientSession, Frame, Kind, Operation, Reply, ALPN,
    MAX_FRAME_LEN,
};
use tango_types::generated::AttrValUnion;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::time::{timeout, Instant};

const DEVICE: &str = "test/quic/counter";
const OBJECT_KEY: &[u8] = b"\x00\xffcounter";
const SERVER: &str = "quic-counter/1";
const WAIT: Duration = Duration::from_secs(5);

struct Counter(i32);
impl DeviceImpl for Counter {}

fn counter_runtime() -> DeviceRuntime {
    let mut runtime = DeviceRuntime::new();
    let class = DeviceClassSpec::new()
        .command(
            "Increment",
            CommandSpec::void_to_long_array(|device: &mut Counter| {
                device.0 += 1;
                Ok(vec![device.0])
            }),
        )
        .scalar_long_attribute(
            "count",
            LongAttribute::new(|device: &mut Counter| Ok(device.0.into())),
        );
    runtime
        .register_class(
            class,
            vec![DeviceRegistration::new(DEVICE, OBJECT_KEY, Counter(41))],
        )
        .unwrap();
    runtime
}

async fn with_listener<Fut: Future<Output = ()>>(
    registry: DeviceRegistry,
    limits: Limits,
    exercise: impl FnOnce(Client, SocketAddr) -> Fut,
) {
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let mut leaf_params = CertificateParams::default();
    leaf_params.subject_alt_names = vec![SanType::IpAddress(Ipv4Addr::LOCALHOST.into())];
    let key = KeyPair::generate().unwrap();
    let leaf = leaf_params.signed_by(&key, &ca, &ca_key).unwrap();
    let listener = Listener::bind(
        (Ipv4Addr::LOCALHOST, 0).into(),
        SERVER,
        registry,
        vec![leaf.der().clone()],
        PrivateKeyDer::Pkcs8(key.serialize_der().into()),
    )
    .unwrap()
    .with_limits(limits);
    let addr = listener.local_addr().unwrap();
    let client = Client::new(ALPN, [ca.der().clone()]).unwrap();
    let (shutdown, stop) = oneshot::channel();

    let (result, ()) = timeout(WAIT, async {
        tokio::join!(
            listener.run(async {
                let _ = stop.await;
            }),
            async {
                exercise(client, addr).await;
                shutdown.send(()).expect("listener exited before shutdown");
            },
        )
    })
    .await
    .expect("QUIC test or listener shutdown timed out");
    result.expect("listener session task failed");
}

async fn receive(stream: &mut ByteStream, session: &mut ClientSession) -> ClientEvent {
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix).await.unwrap();
    let mut bytes = vec![0; frame_size(prefix).expect("invalid response length")];
    bytes[..4].copy_from_slice(&prefix);
    stream.read_exact(&mut bytes[4..]).await.unwrap();
    let (frame, remaining) = decode_frame(&bytes).unwrap().unwrap();
    assert!(remaining.is_empty());
    session.receive(&frame).expect("invalid session response")
}

async fn negotiate(stream: &mut ByteStream) -> ClientSession {
    let mut session = ClientSession::new(SERVER).unwrap();
    stream
        .write_all(&session.hello().unwrap().encode())
        .await
        .unwrap();
    assert_eq!(receive(stream, &mut session).await, ClientEvent::Welcome);
    session
}

async fn assert_healthy_peer(client: &Client, addr: SocketAddr) {
    let mut stream = client.connect(addr, Instant::now() + WAIT).await.unwrap();
    let mut session = negotiate(&mut stream).await;
    stream
        .write_all(&session.open(DEVICE).unwrap().encode())
        .await
        .unwrap();
    assert_eq!(
        receive(&mut stream, &mut session).await,
        ClientEvent::Opened
    );
    stream
        .write_all(&session.request(Operation::Ping).unwrap().encode())
        .await
        .unwrap();
    assert_eq!(
        receive(&mut stream, &mut session).await,
        ClientEvent::Reply(Reply::Empty)
    );
}

async fn assert_session_closed(stream: &mut ByteStream) {
    let read = stream.read(&mut [0]).await;
    assert!(matches!(read, Ok(0) | Err(_)), "unexpected reply: {read:?}");
}

#[tokio::test]
async fn split_and_coalesced_frames_mutate_the_runtime_and_reply_after_fin() {
    let runtime = counter_runtime();
    let registry = runtime.registry();
    with_listener(
        registry.clone(),
        Limits::default(),
        |client, addr| async move {
            let mut stream = client.connect(addr, Instant::now() + WAIT).await.unwrap();
            let mut session = ClientSession::new(SERVER).unwrap();

            // Hold back the rest of OPEN until the server has processed HELLO.
            let mut first_write = session.hello().unwrap().encode();
            first_write.extend_from_slice(&[0, 0]);
            stream.write_all(&first_write).await.unwrap();
            assert_eq!(
                receive(&mut stream, &mut session).await,
                ClientEvent::Welcome
            );

            let open = session.open(DEVICE).unwrap();
            let open_bytes = open.encode();
            assert_eq!(&open_bytes[..2], &[0, 0]);
            let mut second_write = open_bytes[2..].to_vec();
            // Bypass the typed client's one-in-flight rule to pack another OPEN
            // into the same write; both replies must arrive in request order.
            let reopen = Frame::new(Kind::Open, open.id() + 1, open.payload().to_vec()).unwrap();
            second_write.extend(reopen.encode());
            stream.write_all(&second_write).await.unwrap();
            assert_eq!(
                receive(&mut stream, &mut session).await,
                ClientEvent::Opened
            );
            assert_eq!(session.open(DEVICE).unwrap(), reopen);
            assert_eq!(
                receive(&mut stream, &mut session).await,
                ClientEvent::Opened
            );

            let increment = session
                .request(Operation::Command("Increment".into()))
                .unwrap();
            stream.write_all(&increment.encode()).await.unwrap();
            stream.shutdown().await.unwrap();
            assert_eq!(
                receive(&mut stream, &mut session).await,
                ClientEvent::Reply(Reply::Long(42))
            );
            assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        },
    )
    .await;

    let device = registry.by_object_key(OBJECT_KEY).unwrap();
    assert_eq!(
        device.read_attribute("count").unwrap().value,
        AttrValUnion::ATT_LONG(vec![42])
    );
    runtime.shutdown().unwrap();
}

#[tokio::test]
async fn invalid_length_closes_only_the_offending_session() {
    let runtime = counter_runtime();
    let limits = Limits {
        // The bad prefix must cause closure before either I/O or test timeout.
        exchange_timeout: Duration::from_secs(30),
        ..Limits::default()
    };
    with_listener(runtime.registry(), limits, |client, addr| async move {
        let mut bad = client.connect(addr, Instant::now() + WAIT).await.unwrap();
        let mut session = negotiate(&mut bad).await;
        let mut bytes = (MAX_FRAME_LEN as u32 + 1).to_be_bytes().to_vec();
        bytes.extend(session.open(DEVICE).unwrap().encode());
        bad.write_all(&bytes).await.unwrap();
        // No FIN: the server must reject the prefix without waiting for its
        // body or scanning forward to the valid OPEN.
        assert_session_closed(&mut bad).await;
        assert_healthy_peer(&client, addr).await;
    })
    .await;
    runtime.shutdown().unwrap();
}

#[tokio::test]
async fn timeout_closes_peer_while_dispatched_mutation_finishes_once() {
    struct SlowCounter {
        start: Option<oneshot::Sender<()>>,
        resume: mpsc::Receiver<()>,
        count: i32,
    }
    impl DeviceImpl for SlowCounter {}

    let (start, started) = oneshot::channel();
    let (resume, wait) = mpsc::channel();
    let class = DeviceClassSpec::new()
        .command(
            "Increment",
            CommandSpec::void_to_long_array(|d: &mut SlowCounter| {
                d.start
                    .take()
                    .expect("mutation must run only once")
                    .send(())
                    .unwrap();
                d.resume
                    .recv_timeout(WAIT)
                    .expect("test to release the callback");
                d.count += 1;
                Ok(vec![d.count])
            }),
        )
        .scalar_long_attribute(
            "count",
            LongAttribute::new(|d: &mut SlowCounter| Ok(d.count.into())),
        );
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            class,
            vec![DeviceRegistration::new(
                DEVICE,
                OBJECT_KEY,
                SlowCounter {
                    start: Some(start),
                    resume: wait,
                    count: 0,
                },
            )],
        )
        .unwrap();
    let registry = runtime.registry();
    let limits = Limits {
        max_sessions: NonZeroUsize::new(1).unwrap(),
        exchange_timeout: Duration::from_secs(1),
        ..Limits::default()
    };
    with_listener(registry.clone(), limits, |client, addr| async move {
        let mut stream = client.connect(addr, Instant::now() + WAIT).await.unwrap();
        let mut session = negotiate(&mut stream).await;
        stream
            .write_all(&session.open(DEVICE).unwrap().encode())
            .await
            .unwrap();
        assert_eq!(
            receive(&mut stream, &mut session).await,
            ClientEvent::Opened
        );
        let request = session
            .request(Operation::Command("Increment".into()))
            .unwrap();
        stream.write_all(&request.encode()).await.unwrap();
        started.await.unwrap();
        assert_session_closed(&mut stream).await;
        resume.send(()).unwrap();
        assert_healthy_peer(&client, addr).await;
    })
    .await;
    assert_eq!(
        registry
            .by_name(DEVICE)
            .unwrap()
            .read_attribute("count")
            .unwrap()
            .value,
        AttrValUnion::ATT_LONG(vec![1])
    );
    runtime.shutdown().unwrap();
}

#[tokio::test]
async fn exchange_timeout_releases_the_only_session_slot() {
    let runtime = counter_runtime();
    let limits = Limits {
        max_sessions: NonZeroUsize::new(1).unwrap(),
        exchange_timeout: Duration::from_secs(1),
        ..Limits::default()
    };
    with_listener(runtime.registry(), limits, |client, addr| async move {
        let mut stalled = client.connect(addr, Instant::now() + WAIT).await.unwrap();
        let mut session = negotiate(&mut stalled).await;
        let open = session.open(DEVICE).unwrap().encode();
        stalled.write_all(&open[..5]).await.unwrap();
        assert_session_closed(&mut stalled).await;
        assert_healthy_peer(&client, addr).await;
    })
    .await;
    runtime.shutdown().unwrap();
}
