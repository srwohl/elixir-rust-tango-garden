//! Opt-in cross-stack check. TNP is only test data here, not part of the adapter.

use std::net::SocketAddr;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use tango_quic::{CertificateDer, Client};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{timeout_at, Instant};

// Independently written TNP/1 frames for the existing Elixir dual-stack lab.
const HELLO: &[u8] = b"\0\0\0\x45\x01\0\0\0\0\0\0\0\0\x04\0\x0dnegotiation=1\0\x09version=1\0\x0cencoding=cdr\0\x11byte_order=little";
const OPEN: &[u8] = b"\0\0\0\x1f\x03\0\0\0\0\0\0\x01\0\x01\0\x13device=sys/elixir/1";
const OPENED: &[u8] = b"\0\0\0\x1f\x04\0\0\0\0\0\0\x01\0\x01\0\x13device=sys/elixir/1";
const PING: &[u8] =
    b"\0\0\0\x2c\x05\0\0\0\0\0\0\x02\x0d\0\0\0sys/elixir/1\0\0\0\0\x05\0\0\0ping\0\0\0\0\0\0\0\0";
const PONG: &[u8] = b"\0\0\0\x08\x06\0\0\0\0\0\0\x02";

#[tokio::test]
#[ignore = "requires the running Elixir dual-stack lab and its explicit CA"]
async fn passes_literal_tnp_bytes_to_the_elixir_server() {
    let addr: SocketAddr = std::env::var("TANGO_QUIC_ADDR").unwrap().parse().unwrap();
    let ca = CertificateDer::from_pem_file(std::env::var_os("TANGO_QUIC_CA").unwrap()).unwrap();
    let client = Client::new(b"tnp/1", [ca]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = client.connect(addr, deadline).await.unwrap();

    timeout_at(deadline, async {
        stream.write_all(&HELLO[..2]).await.unwrap();
        stream.write_all(&HELLO[2..]).await.unwrap();

        let mut header = [0; 12];
        stream.read_exact(&mut header).await.unwrap();
        assert_eq!(&header[4..], &[2, 0, 0, 0, 0, 0, 0, 0]);
        let len = u32::from_be_bytes(header[..4].try_into().unwrap());
        assert!((10..=512).contains(&len));
        let mut welcome = vec![0; len as usize - 8];
        stream.read_exact(&mut welcome).await.unwrap();
        assert!(welcome
            .windows(b"server=elixircounter/1".len())
            .any(|field| field == b"server=elixircounter/1"));

        stream.write_all(&[OPEN, PING].concat()).await.unwrap();
        let expected = [OPENED, PONG].concat();
        let mut reply = vec![0; expected.len()];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, expected);
        stream.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
