use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, SanType};
use rustls::{ClientConfig, RootCertStore};
use tango_quic::{Client, Error, Listener};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{timeout, Instant};

const ALPN: &[u8] = b"byte-stream-test/1";
const WAIT: Duration = Duration::from_secs(3);

struct Credentials {
    root: tango_quic::CertificateDer<'static>,
    leaf: tango_quic::CertificateDer<'static>,
    key: Vec<u8>,
}

impl Credentials {
    fn generate(san: SanType) -> Self {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().unwrap();
        let ca = params.self_signed(&ca_key).unwrap();
        let mut leaf_params = CertificateParams::default();
        leaf_params.subject_alt_names = vec![san];
        let key = KeyPair::generate().unwrap();
        let leaf = leaf_params.signed_by(&key, &ca, &ca_key).unwrap();
        Self {
            root: ca.der().clone(),
            leaf: leaf.der().clone(),
            key: key.serialize_der(),
        }
    }

    fn loopback() -> Self {
        Self::generate(SanType::IpAddress(Ipv4Addr::LOCALHOST.into()))
    }

    fn listener(&self, addr: SocketAddr, alpn: &[u8]) -> Result<Listener, Error> {
        Listener::bind(
            addr,
            alpn,
            vec![self.leaf.clone()],
            tango_quic::PrivateKeyDer::Pkcs8(self.key.clone().into()),
        )
    }

    fn client(&self, alpn: &[u8]) -> Client {
        Client::new(alpn, [self.root.clone()]).unwrap()
    }

    // Test the listener against a QUIC stack that bypasses our client wrapper.
    fn raw_client(&self, alpn: Option<&[u8]>) -> quinn::Endpoint {
        let mut trust = RootCertStore::empty();
        trust.add(self.root.clone()).unwrap();
        let mut tls = ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_root_certificates(trust)
            .with_no_client_auth();
        tls.alpn_protocols = alpn.into_iter().map(<[u8]>::to_vec).collect();
        let config = quinn::ClientConfig::new(Arc::new(
            quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap(),
        ));
        let mut ep = quinn::Endpoint::client(loopback()).unwrap();
        ep.set_default_client_config(config);
        ep
    }
}

fn loopback() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 0).into()
}

fn deadline() -> Instant {
    Instant::now() + WAIT
}

async fn admit(listener: &Listener) -> tango_quic::Incoming {
    timeout(WAIT, listener.accept()).await.unwrap().unwrap()
}

#[tokio::test]
async fn carries_exact_bytes_across_flow_windows_and_half_close() {
    let creds = Credentials::loopback();
    let listener = creds.listener(loopback(), ALPN).unwrap();
    let addr = listener.local_addr().unwrap();
    assert_ne!(addr.port(), 0);
    assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    let client = creds.client(ALPN);
    let payload: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();

    let server = async {
        let mut stream = admit(&listener).await.open(deadline()).await.unwrap();
        assert_eq!(stream.alpn(), ALPN);
        assert_eq!(stream.peer_addr().ip(), addr.ip());
        let mut prefix = [0; 4];
        stream.read_exact(&mut prefix).await.unwrap();
        assert_eq!(prefix, [0, 0, 0, 5]);
        let mut body = vec![0; 5 + payload.len()];
        stream.read_exact(&mut body).await.unwrap();
        assert_eq!(&body[..5], b"hello");
        assert_eq!(&body[5..], payload);
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        stream.write_all(&payload).await.unwrap();
        stream.finish(deadline()).await.unwrap();
    };
    let peer = async {
        let mut stream = client.connect(addr, deadline()).await.unwrap();
        assert_eq!(stream.alpn(), ALPN);
        assert_eq!(stream.peer_addr(), addr);
        stream.write_all(&[0, 0]).await.unwrap();
        stream.write_all(b"\0\x05hello").await.unwrap();
        stream.write_all(&payload).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut reply = vec![0; payload.len()];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, payload);
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
    };
    timeout(WAIT, async { tokio::join!(server, peer) })
        .await
        .unwrap();
}

#[tokio::test]
async fn rejects_another_ca_and_an_ip_lookalike_dns_san() {
    let trusted = Credentials::loopback();
    let unrelated = Credentials::loopback();
    let dns_only = Credentials::generate(SanType::DnsName("127.0.0.1".try_into().unwrap()));

    for (server_creds, client_creds) in [(&trusted, &unrelated), (&dns_only, &dns_only)] {
        let listener = server_creds.listener(loopback(), ALPN).unwrap();
        let addr = listener.local_addr().unwrap();
        let client = client_creds.client(ALPN);
        let (_, peer) = tokio::join!(
            async { admit(&listener).await.open(deadline()).await },
            client.connect(addr, deadline()),
        );
        assert!(matches!(
            peer,
            Err(Error::Connection(quinn::ConnectionError::TransportError(_)))
        ));
    }
}

#[tokio::test]
async fn refuses_a_mismatched_alpn_during_tls() {
    let creds = Credentials::loopback();
    let listener = creds.listener(loopback(), ALPN).unwrap();
    let addr = listener.local_addr().unwrap();
    let client = creds.client(b"unrelated");
    let (server, peer) = tokio::join!(
        async { admit(&listener).await.open(deadline()).await },
        client.connect(addr, deadline())
    );
    let error = peer
        .err()
        .expect("client opened a stream with the wrong ALPN");
    assert!(
        matches!(error, Error::AlpnMismatch | Error::Connection(_)),
        "{error:?}"
    );
    assert!(matches!(
        server,
        Err(Error::AlpnMismatch | Error::Connection(_))
    ));
}

#[tokio::test]
async fn missing_alpn_never_reaches_a_stream() {
    let creds = Credentials::loopback();
    let listener = creds.listener(loopback(), ALPN).unwrap();
    let addr = listener.local_addr().unwrap();
    let raw = creds.raw_client(None);
    let (server, _) = tokio::join!(
        async { admit(&listener).await.open(deadline()).await },
        timeout(WAIT, raw.connect(addr, "127.0.0.1").unwrap()),
    );
    assert!(matches!(
        server,
        Err(Error::AlpnMismatch) | Err(Error::Connection(_))
    ));
}

#[tokio::test]
async fn negotiation_only_allows_one_peer_bidi_stream_and_no_uni_streams() {
    let creds = Credentials::loopback();
    let listener = creds.listener(loopback(), ALPN).unwrap();
    let raw = creds.raw_client(Some(ALPN));
    let addr = listener.local_addr().unwrap();
    let peer = async {
        let conn = raw.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert!(conn.max_datagram_size().is_none());
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        assert_eq!(send.id().index(), 0);
        send.write_all(b"first").await.unwrap();
        let mut reply = [0; 2];
        recv.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ok");
        let short = Duration::from_millis(50);
        assert!(timeout(short, conn.open_bi()).await.is_err());
        assert!(timeout(short, conn.open_uni()).await.is_err());
        send.finish().unwrap();
        assert_eq!(recv.read(&mut [0]).await.unwrap(), None);
    };
    let server = async {
        let mut stream = admit(&listener).await.open(deadline()).await.unwrap();
        let mut first = [0; 5];
        stream.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"first");
        stream.write_all(b"ok").await.unwrap();
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        stream.finish(deadline()).await.unwrap();
    };
    timeout(WAIT, async { tokio::join!(server, peer) })
        .await
        .unwrap();
}

#[tokio::test]
async fn stalled_admission_has_a_deadline_and_does_not_block_another_peer() {
    let creds = Credentials::loopback();
    let listener = creds.listener(loopback(), ALPN).unwrap();
    let addr = listener.local_addr().unwrap();
    let client = creds.client(ALPN);
    let (admission_done, wait_for_admission) = tokio::sync::oneshot::channel();
    let server = async {
        let first = admit(&listener).await;
        let stalled = async {
            let result = first
                .open(Instant::now() + Duration::from_millis(250))
                .await;
            assert!(matches!(result, Err(Error::TimedOut(_))));
            admission_done.send(()).unwrap();
        };
        let works = async {
            let mut other = admit(&listener).await.open(deadline()).await.unwrap();
            let mut data = [0; 2];
            other.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"hi");
            other.write_all(b"ok").await.unwrap();
            other.finish(deadline()).await.unwrap();
        };
        tokio::join!(stalled, works);
    };
    let peer = async {
        // Keep this connection alive, but never write to its stream.
        let _stalled = client.connect(addr, deadline()).await.unwrap();
        let mut other = client.connect(addr, deadline()).await.unwrap();
        other.write_all(b"hi").await.unwrap();
        let mut result = [0; 2];
        other.read_exact(&mut result).await.unwrap();
        assert_eq!(&result, b"ok");
        assert_eq!(other.read(&mut [0]).await.unwrap(), 0);
        wait_for_admission.await.unwrap();
    };
    timeout(WAIT, async { tokio::join!(server, peer) })
        .await
        .unwrap();
}

#[tokio::test]
async fn closing_listener_stops_accepts_and_ends_the_active_session() {
    let creds = Credentials::loopback();
    let listener = creds.listener(loopback(), ALPN).unwrap();
    let addr = listener.local_addr().unwrap();
    let client = creds.client(ALPN);
    let server = async {
        let mut stream = admit(&listener).await.open(deadline()).await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), 1);
        listener.close();
        assert!(listener.accept().await.is_none());
    };
    let peer = async {
        let mut stream = client.connect(addr, deadline()).await.unwrap();
        stream.write_u8(1).await.unwrap();
        assert!(stream.read_u8().await.is_err());
    };
    timeout(WAIT, async { tokio::join!(server, peer) })
        .await
        .unwrap();
}

#[tokio::test]
async fn rejects_non_loopback_and_invalid_configuration_before_network_io() {
    let creds = Credentials::loopback();
    assert!(matches!(
        creds.listener("0.0.0.0:0".parse().unwrap(), ALPN),
        Err(Error::NotLoopback(_))
    ));
    assert!(matches!(
        creds.listener(loopback(), b""),
        Err(Error::InvalidAlpn)
    ));
    assert!(matches!(
        Client::new(&[1; 256], [creds.root.clone()]),
        Err(Error::InvalidAlpn)
    ));
    assert!(matches!(Client::new(ALPN, []), Err(Error::EmptyTrustStore)));
    let client = creds.client(ALPN);
    assert!(matches!(
        client.connect("[::1]:1".parse().unwrap(), deadline()).await,
        Err(Error::NotLoopback(_))
    ));
}
