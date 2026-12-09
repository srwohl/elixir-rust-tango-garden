#![cfg(feature = "giop-quic")]

use std::fs;
use std::future::Future;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};

use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, SanType};
use tango_cdr::ByteOrder;
use tango_client::{DeviceProxy, InvokeError};
use tango_giop::{giop, quic::ALPN};
use tango_quic::{ByteStream, CertificateDer, Client, Error as QuicError};
use tango_server::attribute::TypedAttribute;
use tango_server::device::DeviceImpl;
use tango_server::device_class::DeviceClassSpec;
use tango_server::runner::QuicConfig;
use tango_server::{ServerBuilder, ServerConfig};
use tango_types::canonical::Attribute;
use tango_types::generated::{AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, TimeVal};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::time::{timeout, Instant};

const DEVICE: &str = "sys/rust/1";
const COUNT: &str = "count";
const WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Scalar(i32);

impl DeviceImpl for Scalar {}

fn scalar_class() -> DeviceClassSpec<Scalar> {
    DeviceClassSpec::new().attribute(
        COUNT,
        TypedAttribute::scalar(|device: &mut Scalar| device.0)
            .with_setter(|device, value| device.0 = value),
    )
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        loop {
            let path = std::env::temp_dir().join(format!(
                "tango-giop-quic-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match builder.create(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create test TLS directory: {err}"),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// The existing rcgen dev-dependency exposes DER, but not its optional PEM feature.
fn pem(label: &str, der: &[u8]) -> String {
    let mut text = format!("-----BEGIN {label}-----\n");
    for line in der.chunks(48) {
        STANDARD.encode_string(line, &mut text);
        text.push('\n');
    }
    text + &format!("-----END {label}-----\n")
}

async fn with_server<F>(exercise: impl FnOnce(SocketAddr, SocketAddr, CertificateDer<'static>) -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let dir = TempDir::new();
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let mut leaf_params = CertificateParams::default();
    leaf_params.subject_alt_names = vec![SanType::IpAddress(Ipv4Addr::LOCALHOST.into())];
    let key = KeyPair::generate().unwrap();
    let leaf = leaf_params.signed_by(&key, &ca, &ca_key).unwrap();
    let tls_cert = dir.0.join("leaf.pem");
    let tls_key = dir.0.join("leaf-key.pem");
    fs::write(&tls_cert, pem("CERTIFICATE", leaf.der().as_ref())).unwrap();
    fs::write(&tls_key, pem("PRIVATE KEY", &key.serialize_der())).unwrap();

    let server = timeout(
        WAIT,
        ServerBuilder::new("counter/1")
            .device(DEVICE, scalar_class(), Scalar::default())
            .bind(ServerConfig {
                quic: Some(QuicConfig {
                    addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    tls_cert,
                    tls_key,
                }),
                ..Default::default()
            }),
    )
    .await
    .expect("runner bind timed out")
    .expect("bind the dual-stack runner");
    let endpoints = server.endpoints();
    let quic = endpoints.quic.expect("runner did not bind QUIC");
    let (stop, shutdown) = oneshot::channel();
    let mut server_task = tokio::spawn(server.serve_until(async {
        let _ = shutdown.await;
    }));

    // Run client assertions in their own task so failures still shut down the runner.
    let mut peer = tokio::spawn(exercise(endpoints.iiop, quic, ca.der().clone()));
    let result = timeout(WAIT, &mut peer).await;
    if result.is_err() {
        peer.abort();
        let _ = peer.await;
    }
    let _ = stop.send(());
    let stopped = timeout(WAIT, &mut server_task).await;
    if stopped.is_err() {
        server_task.abort();
    }
    stopped
        .expect("runner shutdown timed out")
        .expect("runner task failed")
        .expect("runner failed to serve or shut down");
    if let Err(err) = result.expect("GIOP/QUIC exercise timed out") {
        std::panic::resume_unwind(err.into_panic());
    }
}

fn tcp_proxy(addr: SocketAddr) -> DeviceProxy {
    DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:1.2@{addr}/{DEVICE}")).unwrap()
}

fn count(value: i32) -> Attribute {
    Attribute {
        name: COUNT.into(),
        value: AttrValUnion::ATT_LONG(vec![value]),
        quality: AttrQuality::ATTR_VALID,
        time: TimeVal {
            tv_sec: 0,
            tv_usec: 0,
            tv_nsec: 0,
        },
        r_dim: AttributeDim { dim_x: 0, dim_y: 0 },
        w_dim: AttributeDim { dim_x: 1, dim_y: 0 },
        err_list: Vec::new(),
        data_format: Some(AttrDataFormat::SCALAR),
        data_type: None,
    }
}

fn assert_count_read(attr: Attribute, measurement: i32, setpoint: Option<i32>) {
    let (values, write_dim) = match setpoint {
        Some(value) => (vec![measurement, value], (1, 0)),
        None => (vec![measurement], (0, 0)),
    };
    assert!(attr.err_list.is_empty(), "{attr:?}");
    assert_eq!(attr.quality, AttrQuality::ATTR_VALID);
    assert_eq!((attr.r_dim.dim_x, attr.r_dim.dim_y), (1, 0));
    assert_eq!((attr.w_dim.dim_x, attr.w_dim.dim_y), write_dim);
    assert_eq!(attr.value, AttrValUnion::ATT_LONG(values));
}

fn deadline() -> Instant {
    Instant::now() + WAIT
}

#[tokio::test]
async fn iiop_and_giop_quic_share_the_device() {
    with_server(|iiop, quic, root| async move {
        let tcp = tcp_proxy(iiop);
        assert_count_read(
            tcp.read_attribute(COUNT).await.expect("initial TCP read"),
            0,
            None,
        );
        tcp.write_attribute(&count(-42))
            .await
            .expect("TCP seed write");
        let udp = DeviceProxy::connect_giop_quic(
            quic,
            DEVICE.as_bytes().to_vec(),
            [root.clone()],
            deadline(),
        )
        .await
        .expect("connect GIOP/QUIC proxy");
        udp.ping().await.expect("GIOP/QUIC ping");
        assert_count_read(
            udp.read_attribute(COUNT)
                .await
                .expect("QUIC read of TCP seed"),
            -42,
            Some(-42),
        );
        udp.write_attribute(&count(41)).await.expect("QUIC write");
        assert_count_read(
            tcp.read_attribute(COUNT)
                .await
                .expect("TCP read of QUIC write"),
            41,
            Some(41),
        );

        let bad_key =
            DeviceProxy::connect_giop_quic(quic, b"sys/rust/2".to_vec(), [root], deadline())
                .await
                .expect("TLS does not resolve object keys");
        let err = bad_key
            .ping()
            .await
            .expect_err("unknown object key answered ping");
        assert!(
            matches!(&err, InvokeError::SystemException { repo_id, .. }
                if repo_id == "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0"),
            "unexpected error for an unknown object key: {err:?}"
        );
        tcp.ping()
            .await
            .expect("TCP ping after unknown QUIC object key");
    })
    .await;
}

fn request(id: u32, op: &str) -> Vec<u8> {
    giop::encode_request(
        giop::Version::V1_2,
        ByteOrder::Little,
        id,
        DEVICE.as_bytes(),
        op,
        |_| {},
    )
}

async fn read_reply(stream: &mut ByteStream, id: u32) -> (giop::ParsedReply, Vec<u8>) {
    let mut bytes = vec![0; giop::MSG_HEADER_SIZE];
    stream
        .read_exact(&mut bytes)
        .await
        .expect("GIOP reply header");
    let header = giop::parse_message_header(&bytes).unwrap();
    assert_eq!(header.version, giop::Version::V1_2);
    assert_eq!(header.msg_type, giop::MSG_REPLY);
    assert!(
        header.size <= 1024,
        "unexpected reply size: {}",
        header.size
    );
    bytes.resize(giop::MSG_HEADER_SIZE + header.size as usize, 0);
    stream
        .read_exact(&mut bytes[giop::MSG_HEADER_SIZE..])
        .await
        .expect("GIOP reply body");
    let reply = giop::parse_reply(&bytes).unwrap();
    assert_eq!(reply.request_id, id);
    assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
    (reply, bytes)
}

#[tokio::test]
async fn giop_quic_reads_split_and_coalesced_frames() {
    with_server(|_, quic, root| async move {
        let client = Client::new(ALPN, [root]).unwrap();
        let mut stream = client.connect(quic, deadline()).await.unwrap();
        let name = request(2, "_get_name");
        let split = 5;
        let mut first = request(1, "ping");
        first.extend_from_slice(&name[..split]);
        stream.write_all(&first).await.unwrap();
        // Wait for the first reply before sending the rest of the split header.
        read_reply(&mut stream, 1).await;

        let mut second = name[split..].to_vec();
        second.extend(request(3, "ping"));
        second.extend(request(4, "ping"));
        stream.write_all(&second).await.unwrap();
        stream.shutdown().await.unwrap();
        let (reply, bytes) = read_reply(&mut stream, 2).await;
        assert_eq!(reply.body_reader(&bytes).string().unwrap(), DEVICE);
        read_reply(&mut stream, 3).await;
        read_reply(&mut stream, 4).await;
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn giop_quic_rejects_wrong_alpn_and_oversized_frames_without_stopping_tcp() {
    with_server(|iiop, quic, root| async move {
        let tcp = tcp_proxy(iiop);
        tcp.ping().await.expect("initial TCP ping");
        let wrong = Client::new(b"unrelated/1", [root.clone()]).unwrap();
        let err = wrong
            .connect(quic, deadline())
            .await
            .err()
            .expect("GIOP listener accepted unrelated ALPN");
        assert!(
            matches!(err, QuicError::AlpnMismatch | QuicError::Connection(_)),
            "{err:?}"
        );
        tcp.ping().await.expect("TCP ping after ALPN rejection");

        let client = Client::new(ALPN, [root]).unwrap();
        let mut bad = client.connect(quic, deadline()).await.unwrap();
        let mut header = request(1, "ping");
        header.truncate(giop::MSG_HEADER_SIZE);
        header[8..].copy_from_slice(&(16_u32 * 1024 * 1024 + 1).to_le_bytes());
        bad.write_all(&header).await.unwrap();
        // Keep the send half open: the size alone must suffice to reject the frame.
        let read = timeout(Duration::from_secs(2), bad.read(&mut [0]))
            .await
            .expect("oversized GIOP header did not promptly close the session");
        assert!(
            matches!(read, Ok(0) | Err(_)),
            "unexpected data from rejected session: {read:?}"
        );
        tcp.ping()
            .await
            .expect("TCP ping after oversized GIOP frame");

        let mut good = client.connect(quic, deadline()).await.unwrap();
        good.write_all(&request(1, "ping")).await.unwrap();
        read_reply(&mut good, 1).await;
    })
    .await;
}
