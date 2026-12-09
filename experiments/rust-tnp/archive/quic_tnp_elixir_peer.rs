//! Opt-in typed TNP/1 interop with the Elixir dual-stack lab.

use std::net::SocketAddr;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use tango_quic::{ByteStream, CertificateDer, Client};
use tango_tnp::{
    decode_frame, frame_size, ClientEvent, ClientSession, Frame, Operation, Reply, ALPN,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{timeout_at, Instant};

const DEVICE: &str = "sys/elixir/1";
const SERVER: &str = "elixircounter/1";

#[tokio::test]
#[ignore = "requires the running Elixir dual-stack lab and its explicit CA"]
async fn round_trips_typed_tnp_with_the_elixir_counter() {
    let addr: SocketAddr = std::env::var("TANGO_QUIC_ADDR")
        .expect("set TANGO_QUIC_ADDR to the lab's QUIC address")
        .parse()
        .expect("invalid TANGO_QUIC_ADDR");
    let ca = CertificateDer::from_pem_file(
        std::env::var_os("TANGO_QUIC_CA").expect("set TANGO_QUIC_CA to the lab's ca.pem"),
    )
    .expect("could not read the lab CA");
    let client = Client::new(ALPN, [ca]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = client.connect(addr, deadline).await.unwrap();
    assert_eq!(stream.alpn(), ALPN);
    let mut session = ClientSession::new(SERVER).unwrap();

    timeout_at(deadline, async {
        let hello = session.hello().unwrap();
        assert!(matches!(
            exchange(&mut stream, &mut session, hello).await,
            ClientEvent::Welcome
        ));
        let open = session.open(DEVICE).unwrap();
        assert!(matches!(
            exchange(&mut stream, &mut session, open).await,
            ClientEvent::Opened
        ));

        let mut request = async |operation| {
            let frame = session.request(operation).unwrap();
            let ClientEvent::Reply(reply) = exchange(&mut stream, &mut session, frame).await else {
                panic!("expected a TNP reply to REQUEST");
            };
            reply
        };

        assert_eq!(request(Operation::Ping).await, Reply::Empty);
        assert_eq!(
            request(Operation::GetName).await,
            Reply::Text(DEVICE.to_owned())
        );
        let status = request(Operation::GetStatus).await;
        let baseline = request(Operation::Command("GetCount".into())).await;
        let Reply::Long(before) = baseline else {
            panic!("GetCount returned {baseline:?}, expected a counter value");
        };
        assert_eq!(status, Reply::Text(format!("count={before}")));

        let expected = before
            .checked_add(1)
            .expect("lab counter is at DevLong max");
        assert_eq!(
            request(Operation::Command("Increment".into())).await,
            Reply::Long(expected),
            "Increment should add exactly one to the baseline"
        );
        assert_eq!(
            request(Operation::Command("GetCount".into())).await,
            Reply::Long(expected),
            "GetCount should read back the incremented value"
        );
        stream.shutdown().await.unwrap();
    })
    .await
    .expect("TNP exchange exceeded the test deadline");
}

async fn exchange(
    stream: &mut ByteStream,
    session: &mut ClientSession,
    frame: Frame,
) -> ClientEvent {
    let kind = frame.kind();
    let id = frame.id();
    stream.write_all(&frame.encode()).await.unwrap();

    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix).await.unwrap();
    let size = frame_size(prefix).expect("invalid peer frame length");
    let mut bytes = vec![0; size];
    bytes[..prefix.len()].copy_from_slice(&prefix);
    stream.read_exact(&mut bytes[prefix.len()..]).await.unwrap();
    let (frame, remaining) = decode_frame(&bytes)
        .expect("invalid peer frame")
        .expect("incomplete peer frame");
    assert!(remaining.is_empty());

    match session
        .receive(&frame)
        .expect("invalid peer session response")
    {
        ClientEvent::Fault(fault) => panic!("peer returned a fault for {kind:?} #{id}: {fault}"),
        event => event,
    }
}
