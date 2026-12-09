//! Drive the registered GIOP connection over the admitted QUIC stream.

use std::time::Duration;

use tango_giop::quic;
use tango_quic::ByteStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::{spawn_blocking, JoinError};
use tokio::time::{timeout_at, Instant};

use crate::acceptor::{ConnectionError, Incoming, ServerConnection};
use crate::giop_dispatch::dispatch_registered;
use crate::registry::DeviceRegistry;

pub(crate) async fn serve(
    mut stream: ByteStream,
    registry: DeviceRegistry,
    timeout: Duration,
) -> Result<(), JoinError> {
    let peer = stream.peer_addr();
    let mut conn = ServerConnection::with_header_policy(|header| {
        quic::accepts_header(header)
            .then_some(())
            .ok_or(ConnectionError::InvalidQuicHeader)
    });
    let mut buf = [0; 8192];
    let mut deadline = Instant::now() + timeout;
    loop {
        let n = match timeout_at(deadline, stream.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            _ => break,
        };
        if n == 0 {
            if !conn.has_partial_input() {
                let _ = stream.finish(deadline).await;
            }
            break;
        }
        if conn.handle_input(&buf[..n]).is_err() {
            break;
        }
        while let Some(event) = conn.poll_incoming() {
            let Incoming::Request(request, layout) = event else {
                let _ = stream.finish(deadline).await;
                return Ok(());
            };
            if Instant::now() >= deadline {
                return Ok(());
            }
            let registry = registry.clone();
            // Dispatch can wait on the device worker, unlike the framing above.
            let mut work = spawn_blocking(move || {
                dispatch_registered(&mut conn, &registry, request, layout, peer);
                conn
            });
            conn = match timeout_at(deadline, &mut work).await {
                Ok(result) => result?,
                Err(_) => {
                    // The device call might have executed. End the connection
                    // without replay, but retain the admission slot until it returns.
                    drop(stream);
                    return work.await.map(|_| ());
                }
            };
            if let Some(bytes) = conn.poll_transmit() {
                if bytes.len() > quic::MAX_MESSAGE_SIZE
                    || !matches!(
                        timeout_at(deadline, stream.write_all(&bytes)).await,
                        Ok(Ok(()))
                    )
                {
                    return Ok(());
                }
            }
            deadline = Instant::now() + timeout;
        }
    }
    Ok(())
}
