//! The connection actor (docs/18 axis 3 §1): one Tokio task per stream,
//! owning it and the sans-io [`ClientConnection`]. Requests arrive on an
//! mpsc channel carrying the object key/operation/body and a `oneshot`
//! reply sender; the select loop feeds bytes to `handle_input` and resolves
//! oneshots by `request_id`, multiplexing concurrent `invoke`s over the
//! stream. [`crate::registry`] makes two TCP proxies to the same endpoint
//! share an actor (docs/18 decision 7); this module only runs connections.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use tango_cdr::CdrWriter;
use tango_giop::connection::{ClientConnection, ConnectionError, Event, Reply};
use tango_giop::giop;

/// Depth of the per-actor command queue. Generous rather than tuned: backs
/// up only if a caller enqueues faster than one connection's round-trips
/// can drain, which the striped-connection follow-up (docs/18 §3 named
/// trade-off) is the real fix for.
const COMMAND_QUEUE_DEPTH: usize = 256;

/// Bound on the initial TCP handshake in [`ConnectionHandle::connect`]. A
/// Database entry can point at a host that is registered/exported but no
/// longer actually reachable — a server moved to a new IP after a network
/// change, a decommissioned host, a firewalled port — and a bare
/// `TcpStream::connect` has no timeout of its own: the OS can leave a `SYN`
/// unanswered for minutes. Found live (not theoretical): `tango-webview`
/// hung indefinitely fetching a device's `state` because that device's own
/// Database entry (`sys/database/2`, i.e. the Database's self-registration)
/// still pointed at a pre-network-change IP nothing was listening on
/// anymore. Same order of magnitude as cppTango's own default connection
/// timeout (`Tango::Connection`'s 3s default, `set_timeout_millis`'s
/// namesake).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub enum InvokeError {
    Io(String),
    Connection(ConnectionError),
    /// The peer closed the connection before our reply arrived.
    PeerClosed,
    /// The peer sent `MessageError` instead of a reply.
    MessageError,
    /// The connection actor task ended before this request's reply arrived
    /// (e.g. the socket died on someone else's request first).
    ActorGone,
}

pub(crate) enum RequestBody {
    Encoded(Vec<u8>),
    Encode(Box<dyn FnOnce(&mut CdrWriter) + Send>),
}

struct Command {
    object_key: Vec<u8>,
    operation: String,
    body: RequestBody,
    reply: oneshot::Sender<Result<Reply, InvokeError>>,
}

/// The shared, `Weak`-reapable half of a [`ConnectionHandle`]; separated out
/// so [`crate::registry`] can hold a `Weak` reference without depending on
/// anything but the command channel.
///
/// `alive` exists because `Weak`-refcount reaping alone is not enough:
/// `cached_admin`/a caller's own long-lived proxy can each hold an
/// independent `DeviceProxy` (and therefore an independent strong
/// `ConnectionHandle` clone) pointed at the *same* endpoint (docs/18
/// decision 7 shares the actor, not the caching). If the actor dies while
/// even one such holder is idle (never makes another call, so never runs
/// `DeviceProxy::invoke`'s own evict-on-error), that holder's strong
/// reference keeps the `Weak` upgradeable forever — the registry would keep
/// handing out a handle to a dead actor to every *new* lookup too, with no
/// way to self-heal. `alive` is set to `false` by the actor task itself the
/// moment it ends, for any reason, so [`crate::registry::handle_for`] can
/// tell "still referenced" from "still able to answer a request" and
/// reconnect on the latter regardless of who else is still holding a stale
/// clone (docs/18b-style finding, discovered live under `tango-webview`).
#[derive(Debug)]
pub(crate) struct ConnectionHandleInner {
    tx: mpsc::Sender<Command>,
    alive: Arc<AtomicBool>,
    abort_on_drop: Option<tokio::task::AbortHandle>,
}

impl Drop for ConnectionHandleInner {
    fn drop(&mut self) {
        if let Some(task) = &self.abort_on_drop {
            task.abort();
        }
    }
}

/// A cheap, clonable handle to a shared per-endpoint connection actor.
/// Cloning shares the same actor; the actor runs until every clone (and
/// every [`std::sync::Weak`] upgrade in the registry) has been dropped.
#[derive(Debug, Clone)]
pub struct ConnectionHandle(Arc<ConnectionHandleInner>);

impl ConnectionHandle {
    /// Connect a fresh actor to `host:port` at `version` and return a handle
    /// to it. Callers normally reach this through
    /// [`crate::registry::handle_for`] instead of calling it directly, so
    /// that two proxies to the same endpoint end up sharing one actor.
    pub async fn connect(host: &str, port: u16, version: giop::Version) -> io::Result<Self> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("connect to {host}:{port} timed out after {CONNECT_TIMEOUT:?}"),
                )
            })??;
        Ok(Self::spawn(stream, ClientConnection::new(version), false))
    }

    /// Run a private actor on an already-connected stream. A cancelled
    /// identity probe must not leave the actor waiting for a reply indefinitely.
    #[cfg(feature = "giop-quic")]
    pub(crate) fn from_stream(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        conn: ClientConnection,
    ) -> Self {
        Self::spawn(stream, conn, true)
    }

    fn spawn(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        conn: ClientConnection,
        abort_on_drop: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel(COMMAND_QUEUE_DEPTH);
        let alive = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(run(stream, conn, rx, Arc::clone(&alive)));
        Self(Arc::new(ConnectionHandleInner {
            tx,
            alive,
            abort_on_drop: abort_on_drop.then(|| task.abort_handle()),
        }))
    }

    #[cfg(test)]
    pub async fn invoke(
        &self,
        object_key: &[u8],
        operation: &str,
        body: &[u8],
    ) -> Result<Reply, InvokeError> {
        self.invoke_request(object_key, operation, RequestBody::Encoded(body.to_vec()))
            .await
    }

    /// Concurrent requests are matched by `request_id` regardless of reply order.
    pub(crate) async fn invoke_request(
        &self,
        object_key: &[u8],
        operation: &str,
        body: RequestBody,
    ) -> Result<Reply, InvokeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.0
            .tx
            .send(Command {
                object_key: object_key.to_vec(),
                operation: operation.to_string(),
                body,
                reply: reply_tx,
            })
            .await
            .map_err(|_| InvokeError::ActorGone)?;
        reply_rx.await.map_err(|_| InvokeError::ActorGone)?
    }

    pub(crate) fn downgrade(&self) -> std::sync::Weak<ConnectionHandleInner> {
        Arc::downgrade(&self.0)
    }

    /// Whether the actor behind this handle is still running — distinct
    /// from whether this `Arc` is still alive (see [`ConnectionHandleInner`]'s
    /// doc): a `Weak::upgrade` can succeed on a dead actor if some other
    /// clone is still cached elsewhere.
    pub(crate) fn is_alive(&self) -> bool {
        self.0.alive.load(Ordering::Acquire)
    }

    #[cfg(feature = "giop-quic")]
    pub(crate) fn same_actor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn from_inner(inner: Arc<ConnectionHandleInner>) -> Self {
        Self(inner)
    }
}

/// Runs the actor body to completion, then marks `alive` false — for every
/// exit path uniformly (socket death, protocol error, or a clean shutdown
/// once every handle has dropped), so [`ConnectionHandle::is_alive`] is
/// reliable regardless of which of `run_inner`'s several `return`s fired.
async fn run(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    conn: ClientConnection,
    rx: mpsc::Receiver<Command>,
    alive: Arc<AtomicBool>,
) {
    run_inner(stream, conn, rx).await;
    alive.store(false, Ordering::Release);
}

/// The actor body: a single task owning the stream and the sans-io core,
/// multiplexing commands in against replies out until the stream dies or
/// every [`ConnectionHandle`] referencing it has been dropped (the mpsc
/// channel closing is that signal).
async fn run_inner(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut conn: ClientConnection,
    mut rx: mpsc::Receiver<Command>,
) {
    let mut pending: HashMap<u32, oneshot::Sender<Result<Reply, InvokeError>>> = HashMap::new();
    let mut buf = [0u8; 64 * 1024];
    let mut rx_closed = false;

    loop {
        tokio::select! {
            cmd = rx.recv(), if !rx_closed => {
                match cmd {
                    Some(cmd) => {
                        let request_id = match cmd.body {
                            RequestBody::Encoded(bytes) => conn.submit_request(&cmd.object_key, &cmd.operation, &bytes),
                            RequestBody::Encode(encode) => conn.submit_request_with(&cmd.object_key, &cmd.operation, encode),
                        };
                        pending.insert(request_id, cmd.reply);
                        if let Err(e) = flush(&mut stream, &mut conn).await {
                            fail_all(pending, InvokeError::Io(e.to_string()));
                            return;
                        }
                    }
                    None => {
                        // Every ConnectionHandle referencing this actor has
                        // dropped. Finish replies already in flight, then end
                        // — nothing will ever submit another request.
                        rx_closed = true;
                        if pending.is_empty() {
                            return;
                        }
                    }
                }
            }
            n = stream.read(&mut buf) => {
                let n = match n {
                    Ok(n) => n,
                    Err(e) => {
                        fail_all(pending, InvokeError::Io(e.to_string()));
                        return;
                    }
                };
                let input = if n == 0 { &[][..] } else { &buf[..n] };
                if let Err(e) = conn.handle_input(input) {
                    fail_all(pending, InvokeError::Connection(e));
                    return;
                }
                let mut peer_gone = n == 0;
                while let Some(event) = conn.poll_event() {
                    match event {
                        Event::Reply(reply) => {
                            if let Some(tx) = pending.remove(&reply.request_id) {
                                let _ = tx.send(Ok(reply));
                            }
                        }
                        Event::PeerClosed => peer_gone = true,
                        Event::MessageError => {
                            fail_all(pending, InvokeError::MessageError);
                            return;
                        }
                    }
                }
                if peer_gone {
                    fail_all(pending, InvokeError::PeerClosed);
                    return;
                }
                if rx_closed && pending.is_empty() {
                    return;
                }
            }
        }
    }
}

async fn flush(
    stream: &mut (impl AsyncWrite + Unpin),
    conn: &mut ClientConnection,
) -> io::Result<()> {
    while let Some(bytes) = conn.poll_transmit() {
        stream.write_all(&bytes).await?;
    }
    stream.flush().await
}

fn fail_all(pending: HashMap<u32, oneshot::Sender<Result<Reply, InvokeError>>>, err: InvokeError) {
    for (_, tx) in pending {
        let _ = tx.send(Err(err.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop::Version;

    /// Reads exactly one complete GIOP frame off `stream`, leaving any bytes
    /// past it in `buf` for the next call — `buf` must be the same
    /// accumulator across repeated calls on one connection, since a single
    /// `read` can pull in more than one frame at once (two requests
    /// submitted back-to-back commonly land in the same TCP segment). A
    /// fresh `buf` per call would silently drop that trailing frame and the
    /// next call would block forever waiting for bytes already consumed.
    async fn read_full_message(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Vec<u8> {
        let mut chunk = [0u8; 4096];
        loop {
            if buf.len() >= giop::MSG_HEADER_SIZE {
                let header = giop::parse_message_header(buf).expect("valid header");
                let total = giop::MSG_HEADER_SIZE + header.size as usize;
                if buf.len() >= total {
                    return buf.drain(..total).collect();
                }
            }
            let n = stream.read(&mut chunk).await.expect("read");
            assert!(n > 0, "peer closed before sending a full message");
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn reply_for(request_id: u32, value: i32) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| value.cdr_encode(w),
        )
    }

    #[tokio::test]
    async fn invoke_round_trips_over_a_real_socket() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let request = read_full_message(&mut stream, &mut buf).await;
            let parsed = giop::parse_request(&request).expect("parse_request");
            assert_eq!(parsed.object_key, b"sys/tg_test/1");
            assert_eq!(parsed.operation, "state");
            stream
                .write_all(&reply_for(parsed.request_id, 5))
                .await
                .unwrap();
        });

        let handle = ConnectionHandle::connect("127.0.0.1", port, Version::V1_0)
            .await
            .unwrap();
        let reply = handle
            .invoke(b"sys/tg_test/1", "state", &[])
            .await
            .expect("invoke");
        assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
        let mut r = reply.body_reader();
        assert_eq!(i32::cdr_decode(&mut r).unwrap(), 5);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn two_concurrent_invokes_on_one_handle_are_matched_by_request_id_not_arrival_order() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req_a =
                giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            let req_b =
                giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();

            // Reply to the second request first: a FIFO-assuming client
            // would hand request A's caller request B's reply.
            stream
                .write_all(&reply_for(req_b.request_id, 222))
                .await
                .unwrap();
            stream
                .write_all(&reply_for(req_a.request_id, 111))
                .await
                .unwrap();
        });

        let handle = ConnectionHandle::connect("127.0.0.1", port, Version::V1_0)
            .await
            .unwrap();
        let (reply_a, reply_b) = tokio::join!(
            handle.invoke(b"dev/a/1", "op_a", &[]),
            handle.invoke(b"dev/a/1", "op_b", &[]),
        );

        let reply_a = reply_a.expect("invoke a");
        let reply_b = reply_b.expect("invoke b");
        assert_eq!(i32::cdr_decode(&mut reply_a.body_reader()).unwrap(), 111);
        assert_eq!(i32::cdr_decode(&mut reply_b.body_reader()).unwrap(), 222);

        server.await.unwrap();
    }
}
