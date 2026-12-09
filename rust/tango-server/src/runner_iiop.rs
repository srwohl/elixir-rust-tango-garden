//! Managed IIOP listener for the server runner.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::task::{Id, JoinSet};

use crate::{blocking, registry::DeviceRegistry};

const MAX_IIOP_CONNECTIONS: usize = 16;
const TCP_IO_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(50);

/// Signal `shutdown` and await this future before tearing down the device
/// runtime. Closing sockets interrupts I/O, not device calls already running.
pub(crate) async fn serve(
    listener: TcpListener,
    registry: DeviceRegistry,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    tokio::pin!(shutdown);
    let mut workers = JoinSet::new();
    let mut sockets = ActiveSockets::default();
    let result = loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break Ok(()),
            Some(done) = workers.join_next_with_id() => match done {
                Ok((id, ())) => { sockets.0.remove(&id); }
                Err(error) => break Err(io::Error::other(error)),
            },
            accepted = listener.accept(), if workers.len() < MAX_IIOP_CONNECTIONS => {
                let socket = match accepted {
                    Ok((stream, _)) => blocking_socket(stream).ok(),
                    Err(error) if matches!(error.kind(), io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset | io::ErrorKind::Interrupted) => None,
                    Err(error) => break Err(error),
                };
                let Some((stream, shutdown_handle)) = socket else {
                    // A burst of failed accepts or socket setups (such as fd
                    // exhaustion during try_clone) must not spin the loop.
                    tokio::select! {
                        () = &mut shutdown => break Ok(()),
                        () = tokio::time::sleep(ACCEPT_RETRY_DELAY) => {}
                    }
                    continue;
                };
                let registry = registry.clone();
                let worker = workers.spawn_blocking(move || {
                    // Bad frames, disconnects, and socket timeouts are peer-local.
                    let _ = blocking::serve_registered_conn(stream, &registry);
                });
                sockets.0.insert(worker.id(), shutdown_handle);
            }
        }
    };

    drop(listener);
    drop(sockets);
    workers.shutdown().await;
    result
}

#[derive(Default)]
struct ActiveSockets(HashMap<Id, TcpStream>);

impl Drop for ActiveSockets {
    fn drop(&mut self) {
        // Blocking workers own another handle. Dropping this handle alone
        // doesn't interrupt their I/O, even if the serving future is dropped.
        for socket in self.0.values() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

fn blocking_socket(stream: tokio::net::TcpStream) -> io::Result<(TcpStream, TcpStream)> {
    let stream = stream.into_std()?;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TCP_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(TCP_IO_TIMEOUT))?;
    let shutdown_handle = stream.try_clone()?;
    Ok((stream, shutdown_handle))
}
