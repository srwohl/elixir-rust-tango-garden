//! Native QUIC byte transport. Framework code configures
//! listeners and clients; device implementations never depend on this crate.
//!
//! The transport exposes one ordered, bidirectional byte stream per connection.
//! It does not interpret application frames, Tango names, or Database endpoint offers.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use quinn::crypto::rustls::{
    HandshakeData, NoInitialCipherSuite, QuicClientConfig, QuicServerConfig,
};
use quinn::{Connection, Endpoint, RecvStream, SendStream, TransportConfig, VarInt};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::time::{timeout_at, Instant};

pub use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const WINDOW: VarInt = VarInt::from_u32(65_536);
const IDLE_TIMEOUT_MS: VarInt = VarInt::from_u32(10_000);

#[derive(Debug, Error)]
pub enum Error {
    #[error("QUIC pilot requires 127.0.0.1, got {0}")]
    NotLoopback(SocketAddr),
    #[error("QUIC network profile requires IPv4 and a unicast peer address, got {0}")]
    InvalidNetworkAddress(SocketAddr),
    #[error("ALPN must contain 1 to 255 bytes")]
    InvalidAlpn,
    #[error("the client requires an explicit CA certificate")]
    EmptyTrustStore,
    #[error("the ALPN selected by TLS does not match the configured protocol")]
    AlpnMismatch,
    #[error("the pilot requires client-initiated bidirectional stream 0")]
    UnexpectedStream,
    #[error("QUIC peer stopped receiving with application code {0}")]
    PeerStopped(VarInt),
    #[error("QUIC operation deadline elapsed")]
    TimedOut(#[from] tokio::time::error::Elapsed),
    #[error("QUIC endpoint or stream I/O: {0}")]
    Io(#[from] io::Error),
    #[error("TLS configuration: {0}")]
    Tls(#[from] rustls::Error),
    #[error("QUIC TLS configuration: {0}")]
    QuicTls(#[from] NoInitialCipherSuite),
    #[error("could not initiate QUIC connection: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("QUIC connection failed: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("could not confirm QUIC stream delivery: {0}")]
    Delivery(#[from] quinn::StoppedError),
}

impl Error {
    /// A connect attempt timed out without an explicit TLS/ALPN or protocol rejection.
    pub fn is_connect_timeout(&self) -> bool {
        matches!(
            self,
            Self::TimedOut(_) | Self::Connection(quinn::ConnectionError::TimedOut)
        )
    }
}

/// A UDP listener on IPv4 loopback, owned by a Tokio runtime.
pub struct Listener {
    endpoint: Endpoint,
    alpn: Arc<[u8]>,
    network: bool,
}

impl Listener {
    /// Bind with a TLS identity and one ALPN. Port zero selects a free UDP port.
    pub fn bind(
        addr: SocketAddr,
        alpn: &[u8],
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, Error> {
        require_loopback(addr)?;
        Self::bind_with(addr, alpn, cert_chain, key, false)
    }

    /// Opt in to serving an IPv4 interface. This does not advertise an address.
    pub fn bind_network(
        addr: SocketAddr,
        alpn: &[u8],
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, Error> {
        if !addr.is_ipv4() {
            return Err(Error::InvalidNetworkAddress(addr));
        }
        Self::bind_with(addr, alpn, cert_chain, key, true)
    }

    fn bind_with(
        addr: SocketAddr,
        alpn: &[u8],
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        network: bool,
    ) -> Result<Self, Error> {
        validate_alpn(alpn)?;
        let mut tls = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(cert_chain, key)?;
        tls.alpn_protocols = vec![alpn.to_vec()];
        tls.send_tls13_tickets = 0;
        tls.max_early_data_size = 0;

        let mut config =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        config.transport_config(transport(1)).migration(false);

        Ok(Self {
            endpoint: Endpoint::server(config, addr)?,
            alpn: Arc::from(alpn),
            network,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Receive an incoming connection without waiting for its handshake or first
    /// stream. The caller can admit several peers independently, with a bounded
    /// number of tasks and a deadline for each. Returns `None` after `close`.
    pub async fn accept(&self) -> Option<Incoming> {
        let pending = self.endpoint.accept().await?;
        Some(Incoming {
            pending,
            alpn: self.alpn.clone(),
            network: self.network,
        })
    }

    /// Stop accepting and immediately close every active session. Drain RPC
    /// work and finish outstanding streams before calling this if needed.
    pub fn close(&self) {
        self.endpoint.close(0u32.into(), b"");
    }
}

/// A pending server-side admission. Dropping it refuses the connection.
pub struct Incoming {
    pending: quinn::Incoming,
    alpn: Arc<[u8]>,
    network: bool,
}

impl Incoming {
    /// Finish TLS and accept stream 0 under one deadline. QUIC announces the
    /// stream to the peer when the client first writes, not when it opens it.
    pub async fn open(self, deadline: Instant) -> Result<ByteStream, Error> {
        if self.network {
            require_unicast(self.pending.remote_address())?;
        } else {
            require_loopback(self.pending.remote_address())?;
        }
        let conn = timeout_at(deadline, self.pending).await??;
        validate_session(&conn, &self.alpn)?;
        let (send, recv) = timeout_at(deadline, conn.accept_bi()).await??;
        ByteStream::new(conn, send, recv, self.alpn)
    }
}

/// A reusable client endpoint. The TCP/IP Database address and discovery are
/// resolved elsewhere; this adapter only dials the selected QUIC peer.
pub struct Client {
    endpoint: Endpoint,
    alpn: Arc<[u8]>,
    network: bool,
}

impl Client {
    /// Bind an ephemeral UDP port. The supplied roots are the only trust anchors;
    /// rustls verifies the peer certificate against the loopback IP SAN.
    pub fn new(
        alpn: &[u8],
        roots: impl IntoIterator<Item = CertificateDer<'static>>,
    ) -> Result<Self, Error> {
        Self::new_with(alpn, roots, false)
    }

    /// Use the host's IPv4 routing table and verify the peer's numeric IP SAN.
    pub fn new_network(
        alpn: &[u8],
        roots: impl IntoIterator<Item = CertificateDer<'static>>,
    ) -> Result<Self, Error> {
        Self::new_with(alpn, roots, true)
    }

    fn new_with(
        alpn: &[u8],
        roots: impl IntoIterator<Item = CertificateDer<'static>>,
        network: bool,
    ) -> Result<Self, Error> {
        validate_alpn(alpn)?;
        let mut trust = RootCertStore::empty();
        for cert in roots {
            trust.add(cert)?;
        }
        if trust.is_empty() {
            return Err(Error::EmptyTrustStore);
        }

        let mut tls = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(trust)
            .with_no_client_auth();
        tls.alpn_protocols = vec![alpn.to_vec()];
        tls.resumption = rustls::client::Resumption::disabled();
        tls.enable_early_data = false;

        let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        config.transport_config(transport(0));
        let bind = if network {
            Ipv4Addr::UNSPECIFIED
        } else {
            LOOPBACK
        };
        let mut endpoint = Endpoint::client((bind, 0).into())?;
        endpoint.set_default_client_config(config);

        Ok(Self {
            endpoint,
            alpn: Arc::from(alpn),
            network,
        })
    }

    /// Establish a verified connection and open its sole application stream.
    /// No bytes can be sent with this adapter before the full TLS handshake.
    pub async fn connect(&self, addr: SocketAddr, deadline: Instant) -> Result<ByteStream, Error> {
        if self.network {
            require_unicast(addr)?;
        } else {
            require_loopback(addr)?;
        }
        let conn = timeout_at(
            deadline,
            self.endpoint.connect(addr, &addr.ip().to_string())?,
        )
        .await??;
        validate_session(&conn, &self.alpn)?;
        let (send, recv) = timeout_at(deadline, conn.open_bi()).await??;
        ByteStream::new(conn, send, recv, self.alpn.clone())
    }
}

/// The byte-stream interface for the framework's RPC binding. Tokio read/write
/// calls have no message boundaries; callers supply deadlines for application
/// reads and writes. Keep the stream alive while waiting for the peer's reply.
pub struct ByteStream {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    alpn: Arc<[u8]>,
}

impl ByteStream {
    fn new(
        conn: Connection,
        send: SendStream,
        recv: RecvStream,
        alpn: Arc<[u8]>,
    ) -> Result<Self, Error> {
        if send.id().index() != 0 {
            return Err(Error::UnexpectedStream);
        }
        Ok(Self {
            conn,
            send,
            recv,
            alpn,
        })
    }

    pub fn peer_addr(&self) -> SocketAddr {
        self.conn.remote_address()
    }

    pub fn alpn(&self) -> &[u8] {
        &self.alpn
    }

    /// Send FIN and wait for transport acknowledgement of queued bytes before
    /// dropping the final connection handle. The receive direction stays open.
    /// Use plain Tokio `shutdown` when FIN without waiting is sufficient.
    pub async fn finish(&mut self, deadline: Instant) -> Result<(), Error> {
        timeout_at(deadline, self.shutdown()).await??;
        match timeout_at(deadline, self.send.stopped()).await?? {
            None => Ok(()),
            Some(code) => Err(Error::PeerStopped(code)),
        }
    }
}

impl AsyncRead for ByteStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for ByteStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

// Select the classical TLS provider explicitly even if a consuming app enables
// another provider through Cargo feature unification. PQ is not in this profile.
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn transport(peer_bidi_streams: u8) -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(peer_bidi_streams.into())
        .max_concurrent_uni_streams(0u8.into())
        .datagram_receive_buffer_size(None)
        .stream_receive_window(WINDOW)
        .receive_window(WINDOW)
        .max_idle_timeout(Some(IDLE_TIMEOUT_MS.into()));
    Arc::new(config)
}

fn require_loopback(addr: SocketAddr) -> Result<(), Error> {
    match addr {
        SocketAddr::V4(addr) if *addr.ip() == LOOPBACK => Ok(()),
        _ => Err(Error::NotLoopback(addr)),
    }
}

fn require_unicast(addr: SocketAddr) -> Result<(), Error> {
    match addr {
        SocketAddr::V4(addr)
            if addr.port() != 0
                && addr.ip().octets()[0] != 0
                && !addr.ip().is_multicast()
                && !addr.ip().is_broadcast() =>
        {
            Ok(())
        }
        _ => Err(Error::InvalidNetworkAddress(addr)),
    }
}

fn validate_alpn(alpn: &[u8]) -> Result<(), Error> {
    if (1..=255).contains(&alpn.len()) {
        Ok(())
    } else {
        Err(Error::InvalidAlpn)
    }
}

fn validate_session(conn: &Connection, alpn: &[u8]) -> Result<(), Error> {
    let selected = conn
        .handshake_data()
        .and_then(|data| data.downcast::<HandshakeData>().ok())
        .and_then(|data| data.protocol);
    if selected.as_deref() != Some(alpn) {
        conn.close(0u32.into(), b"required ALPN not negotiated");
        return Err(Error::AlpnMismatch);
    }
    Ok(())
}
