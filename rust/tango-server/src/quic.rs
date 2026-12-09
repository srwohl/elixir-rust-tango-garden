//! Framework admission and session limits for GIOP over QUIC.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::Duration;

pub use tango_quic::{CertificateDer, PrivateKeyDer};
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;

use crate::registry::DeviceRegistry;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// A slot covers admission, stream I/O, and any in-flight device call.
    pub max_sessions: NonZeroUsize,
    pub admission_timeout: Duration,
    /// Time to read one frame and send its response, including dispatch. This
    /// does not cancel a running device callback or release its admission slot.
    pub exchange_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_sessions: NonZeroUsize::new(32).unwrap(),
            admission_timeout: Duration::from_secs(5),
            exchange_timeout: Duration::from_secs(5),
        }
    }
}

pub struct Listener {
    transport: tango_quic::Listener,
    registry: DeviceRegistry,
    limits: Limits,
}

impl Listener {
    /// Bind an IPv4 loopback endpoint for GIOP over QUIC on the current Tokio
    /// runtime. Port zero asks the OS for an available UDP port.
    pub fn bind_giop(
        addr: SocketAddr,
        registry: DeviceRegistry,
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> io::Result<Self> {
        let transport = tango_quic::Listener::bind(addr, tango_giop::quic::ALPN, cert_chain, key)
            .map_err(io::Error::other)?;
        Ok(Self {
            transport,
            registry,
            limits: Limits::default(),
        })
    }

    pub(crate) fn bind_giop_network(
        addr: SocketAddr,
        registry: DeviceRegistry,
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> io::Result<Self> {
        let transport =
            tango_quic::Listener::bind_network(addr, tango_giop::quic::ALPN, chain, key)
                .map_err(io::Error::other)?;
        Ok(Self {
            transport,
            registry,
            limits: Limits::default(),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.transport.local_addr()
    }

    pub(crate) fn with_registry(mut self, registry: DeviceRegistry) -> Self {
        self.registry = registry;
        self
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Serve independently admitted connections until shutdown. Peer I/O and
    /// protocol failures affect only that connection. Shutdown closes streams;
    /// already dispatched device work can still run and is never replayed.
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> Result<(), JoinError> {
        let mut sessions = JoinSet::new();
        tokio::pin!(shutdown);
        let result = loop {
            tokio::select! {
                biased;
                _ = &mut shutdown => break Ok(()),
                done = sessions.join_next(), if !sessions.is_empty() => {
                    if let Some(Ok(Err(err)) | Err(err)) = done {
                        break Err(err);
                    }
                }
                incoming = self.transport.accept(), if sessions.len() < self.limits.max_sessions.get() => {
                    let Some(incoming) = incoming else { break Ok(()) };
                    let registry = self.registry.clone();
                    let limits = self.limits;
                    let deadline = Instant::now() + limits.admission_timeout;
                    sessions.spawn(async move {
                        let Ok(stream) = incoming.open(deadline).await else { return Ok(()) };
                        crate::giop_quic::serve(stream, registry, limits.exchange_timeout).await
                    });
                }
            }
        };
        self.transport.close();
        sessions.shutdown().await;
        result
    }
}
