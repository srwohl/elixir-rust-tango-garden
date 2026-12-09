#![cfg(feature = "giop-quic")]

use std::net::Ipv4Addr;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, SanType};
use tango_cdr::{ByteOrder, Cdr};
use tango_client::{DeviceProxy, InvokeError};
use tango_giop::{giop, quic::ALPN};
use tango_quic::{Listener, PrivateKeyDer};
use tango_types::generated::DevState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::{timeout_at, Instant};

#[tokio::test]
async fn direct_proxy_uses_verified_quic_without_tcp_fallback() {
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let mut leaf_params = CertificateParams::default();
    leaf_params.subject_alt_names = vec![SanType::IpAddress(Ipv4Addr::LOCALHOST.into())];
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();

    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let quic = Listener::bind(
        addr,
        ALPN,
        vec![leaf.der().clone()],
        PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
    )
    .unwrap();
    let object_key = b"sys/test/1";
    let deadline = Instant::now() + Duration::from_secs(5);

    let server = async {
        let mut stream = quic.accept().await.unwrap().open(deadline).await.unwrap();
        assert_eq!(stream.alpn(), ALPN);
        let mut frame = vec![0; giop::MSG_HEADER_SIZE];
        stream.read_exact(&mut frame).await.unwrap();
        let header = giop::parse_message_header(&frame).unwrap();
        assert_eq!(header.version, giop::Version::V1_2);
        frame.resize(giop::MSG_HEADER_SIZE + header.size as usize, 0);
        stream
            .read_exact(&mut frame[giop::MSG_HEADER_SIZE..])
            .await
            .unwrap();
        let request = giop::parse_request(&frame).unwrap();
        assert_eq!(request.object_key, object_key);
        assert_eq!(request.operation, "_get_state");
        let reply = giop::encode_reply(
            giop::Version::V1_2,
            ByteOrder::Little,
            request.request_id,
            giop::NO_EXCEPTION,
            |w| DevState::ON.cdr_encode(w),
        );
        stream.write_all(&reply).await.unwrap();
        stream
    };
    let client = async {
        let proxy =
            DeviceProxy::connect_giop_quic(addr, object_key.to_vec(), [ca.der().clone()], deadline)
                .await
                .unwrap();
        assert_eq!(proxy.idl_version(), 5);
        assert_eq!(proxy.state().await.unwrap(), DevState::ON);
        proxy
    };

    timeout_at(deadline, async {
        tokio::select! {
            biased;
            attempted_tcp = tcp.accept() => panic!("unexpected TCP dial: {attempted_tcp:?}"),
            () = async {
                let (stream, proxy) = tokio::join!(server, client);
                quic.close();
                drop(stream);
                assert!(matches!(proxy.ping().await, Err(InvokeError::Connection(_))));
                assert!(matches!(proxy.clone().ping().await, Err(InvokeError::Connection(_))));
            } => {}
        }
    })
    .await
    .expect("QUIC setup, RPC, and connection-loss checks exceeded the deadline");
}
