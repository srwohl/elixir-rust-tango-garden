//! The hidden per-process registry (docs/18 decision 3): endpoint →
//! connection actor, so two proxies to the same server share one connection
//! (decision 7) without `DeviceProxy::new` growing into an `ApiUtil`.
//! Entries hold `Weak` handles: when the last proxy using an endpoint drops
//! its clone of the [`ConnectionHandle`], the actor's mpsc channel closes,
//! the actor task ends on its own, and the next lookup finds a dead `Weak`
//! and reaps it by overwriting it with a fresh connection. Explicitly not
//! held here: the tokio runtime (the caller's), per-proxy settings, any
//! codec state — see docs/18 "What the registry holds (and refuses to
//! hold)".

use std::collections::HashMap;
use std::io;
use std::sync::Weak;

use tokio::sync::{Mutex, OnceCell};

use tango_giop::giop;
use tango_zmq_events::consumer::ConsumerHandle;

use crate::connection::{ConnectionHandle, ConnectionHandleInner};

type Endpoint = (String, u16);

fn registry() -> &'static Mutex<HashMap<Endpoint, Weak<ConnectionHandleInner>>> {
    static REGISTRY: std::sync::OnceLock<Mutex<HashMap<Endpoint, Weak<ConnectionHandleInner>>>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The single process-wide ZMQ event consumer (docs/18 decision 6), spawned
/// on the first `subscribe_event` anywhere in this process and shared by
/// every later one regardless of which device or server it targets. Unlike
/// [`handle_for`]'s per-endpoint connections, this is not `Weak`-reaped: one
/// consumer actor for the process lifetime is the whole point of decision 6
/// (a real cppTango client keeps its `ZmqEventConsumer` singleton the same
/// way).
fn consumer_cell() -> &'static OnceCell<ConsumerHandle> {
    static CONSUMER: std::sync::OnceLock<OnceCell<ConsumerHandle>> = std::sync::OnceLock::new();
    CONSUMER.get_or_init(OnceCell::new)
}

pub(crate) async fn consumer_handle() -> ConsumerHandle {
    consumer_cell()
        .get_or_init(|| async { ConsumerHandle::spawn_with_heartbeat_timeout(heartbeat_timeout()) })
        .await
        .clone()
}

/// The process-wide consumer's heartbeat-loss timeout, overridable via
/// `TANGO_HEARTBEAT_TIMEOUT_S` — found live: `tango_zmq_events::consumer`'s
/// hardcoded default (20s, "2x cppTango's assumed 10s heartbeat push
/// period") trips on almost every cycle against a device whose actual
/// heartbeat push period runs close to or past that default, independent of
/// subscription count or load (confirmed against a real TangoTest instance:
/// losses recurred at the same rate with 2 trivial subscriptions as with 70).
/// Since this consumer is a process-wide singleton ([`consumer_cell`]),
/// there is no per-subscription knob for this — one env var for the whole
/// process, read once at first use.
fn heartbeat_timeout() -> std::time::Duration {
    std::env::var("TANGO_HEARTBEAT_TIMEOUT_S")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(std::time::Duration::from_secs)
        .unwrap_or(tango_zmq_events::consumer::DEFAULT_HEARTBEAT_TIMEOUT)
}

/// Look up a live connection actor for `host:port`, or connect and spawn a
/// fresh one. Two calls for the same endpoint — from any number of
/// `DeviceProxy`s — return handles to the *same* actor; the lock is held
/// across the (rare) connect, so two racing first-callers cannot each spawn
/// their own actor for the same endpoint.
pub(crate) async fn handle_for(
    host: &str,
    port: u16,
    version: giop::Version,
) -> io::Result<ConnectionHandle> {
    let key = (host.to_string(), port);
    let mut map = registry().lock().await;

    if let Some(inner) = map.get(&key).and_then(Weak::upgrade) {
        let handle = ConnectionHandle::from_inner(inner);
        // `Weak::upgrade` succeeding only proves *someone* still holds a
        // strong `ConnectionHandle` clone — not that its actor is still
        // running. A caller with its own independent `DeviceProxy` to this
        // same endpoint (e.g. `cached_admin`'s separate proxy, or two
        // devices on one server each cached independently) can sit idle
        // holding a clone of a handle whose actor already died; without
        // this check that stale strong reference would block reaping
        // forever, and every *new* lookup would keep receiving the same
        // dead actor with no way to self-heal (see `ConnectionHandleInner`'s
        // doc). Checking `is_alive()` explicitly decouples "still
        // referenced" from "still able to answer a request".
        if handle.is_alive() {
            return Ok(handle);
        }
    }

    let handle = ConnectionHandle::connect(host, port, version).await?;
    map.insert(key, handle.downgrade());
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop::Version;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// Reads exactly one complete GIOP frame off `stream`, leaving any bytes
    /// past it in `buf` for the next call — `buf` must be the same
    /// accumulator across repeated calls on one connection, since a single
    /// `read` can pull in more than one frame at once. A fresh `buf` per
    /// call would silently drop the trailing frame and the next call would
    /// block forever waiting for bytes already consumed.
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
    async fn two_lookups_of_the_same_endpoint_share_one_actor() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        // The server accepts exactly once. If `handle_for` spawned a second
        // actor for the same endpoint, its connect would have nothing to
        // accept it and this test would hang and time out.
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            for _ in 0..2 {
                let parsed =
                    giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
                stream
                    .write_all(&reply_for(parsed.request_id, 42))
                    .await
                    .unwrap();
            }
        });

        let h1 = handle_for("127.0.0.1", port, Version::V1_0).await.unwrap();
        let h2 = handle_for("127.0.0.1", port, Version::V1_0).await.unwrap();

        let r1 = h1.invoke(b"dev/a/1", "op1", &[]).await.expect("invoke 1");
        let r2 = h2.invoke(b"dev/a/1", "op2", &[]).await.expect("invoke 2");
        assert_eq!(i32::cdr_decode(&mut r1.body_reader()).unwrap(), 42);
        assert_eq!(i32::cdr_decode(&mut r2.body_reader()).unwrap(), 42);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn different_endpoints_get_different_actors() {
        let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port_a = listener_a.local_addr().unwrap().port();
        let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port_b = listener_b.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut a, _) = listener_a.accept().await.unwrap();
            let (mut b, _) = listener_b.accept().await.unwrap();
            let mut buf_a = Vec::new();
            let mut buf_b = Vec::new();
            // Reply to each connection right after reading it: the client
            // below awaits `ha.invoke()` to completion before ever calling
            // `hb.invoke()`, so batching both reads before either reply
            // would deadlock (b's request never arrives until a's invoke
            // returns, which never happens until b's request is read).
            let ra = giop::parse_request(&read_full_message(&mut a, &mut buf_a).await).unwrap();
            a.write_all(&reply_for(ra.request_id, 1)).await.unwrap();
            let rb = giop::parse_request(&read_full_message(&mut b, &mut buf_b).await).unwrap();
            b.write_all(&reply_for(rb.request_id, 2)).await.unwrap();
        });

        let ha = handle_for("127.0.0.1", port_a, Version::V1_0)
            .await
            .unwrap();
        let hb = handle_for("127.0.0.1", port_b, Version::V1_0)
            .await
            .unwrap();

        let ra = ha.invoke(b"dev/a/1", "op", &[]).await.expect("invoke a");
        let rb = hb.invoke(b"dev/b/1", "op", &[]).await.expect("invoke b");
        assert_eq!(i32::cdr_decode(&mut ra.body_reader()).unwrap(), 1);
        assert_eq!(i32::cdr_decode(&mut rb.body_reader()).unwrap(), 2);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_dropped_endpoint_is_reaped_and_reconnected_on_next_lookup() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        // Two accepts: the first actor dies with its only handle, so the
        // second lookup must reconnect rather than reuse a dead `Weak`.
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let parsed =
                    giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
                stream
                    .write_all(&reply_for(parsed.request_id, 7))
                    .await
                    .unwrap();
            }
        });

        {
            let h1 = handle_for("127.0.0.1", port, Version::V1_0).await.unwrap();
            let r1 = h1.invoke(b"dev/a/1", "op", &[]).await.expect("invoke 1");
            assert_eq!(i32::cdr_decode(&mut r1.body_reader()).unwrap(), 7);
            // `h1` drops here — the only strong reference to its actor, so
            // the registry's `Weak` fails to upgrade on the very next
            // lookup regardless of how far the actor task itself has run.
        }

        let h2 = handle_for("127.0.0.1", port, Version::V1_0).await.unwrap();
        let r2 = h2.invoke(b"dev/a/1", "op", &[]).await.expect("invoke 2");
        assert_eq!(i32::cdr_decode(&mut r2.body_reader()).unwrap(), 7);

        server.await.unwrap();
    }

    /// The bug found live under `tango-webview`: two independent lookups of
    /// the same endpoint (e.g. a device's own proxy and its separately
    /// cached admin device, or two devices on one server) share one actor.
    /// If that actor dies while the *first* handle is simply never used
    /// again (no call, so no chance to notice and evict) — not dropped,
    /// just idle — its strong reference alone used to keep the registry's
    /// `Weak` upgrading forever, so a brand new `handle_for` lookup kept
    /// receiving the same dead actor indefinitely. `is_alive()` must let a
    /// second lookup reconnect regardless of the first handle's fate.
    #[tokio::test]
    async fn a_dead_actor_is_replaced_even_while_another_handle_still_holds_it_idle() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            // First connection: accept, answer one request, then close the
            // socket outright (simulating the transient death) instead of
            // answering a second request.
            {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let parsed =
                    giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
                stream
                    .write_all(&reply_for(parsed.request_id, 1))
                    .await
                    .unwrap();
                // Dropping `stream` here closes the socket; the actor's
                // next `stream.read` sees EOF/an error and the task ends.
            }
            // Second connection: the reconnect this test expects to happen.
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let parsed =
                giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            stream
                .write_all(&reply_for(parsed.request_id, 2))
                .await
                .unwrap();
        });

        // `h1` mimics a second, independent `DeviceProxy` to the same
        // endpoint (e.g. `cached_admin`'s own proxy) — held here, never
        // dropped, and never used again after the actor dies.
        let h1 = handle_for("127.0.0.1", port, Version::V1_0).await.unwrap();
        let r1 = h1.invoke(b"dev/a/1", "op", &[]).await.expect("invoke 1");
        assert_eq!(i32::cdr_decode(&mut r1.body_reader()).unwrap(), 1);

        // Give the actor's read loop a moment to observe the closed socket
        // and mark itself dead before the next lookup races it.
        for _ in 0..200 {
            if !h1.is_alive() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(
            !h1.is_alive(),
            "actor should have died after the socket closed"
        );

        // A second, independent lookup (a different `DeviceProxy`'s own
        // `connection_handle()` call) must reconnect, not hand back `h1`'s
        // now-dead actor just because `h1` itself is still alive and
        // referenced.
        let h2 = handle_for("127.0.0.1", port, Version::V1_0).await.unwrap();
        let r2 = h2
            .invoke(b"dev/a/1", "op", &[])
            .await
            .expect("invoke 2 must reconnect, not reuse the dead actor");
        assert_eq!(i32::cdr_decode(&mut r2.body_reader()).unwrap(), 2);

        drop(h1);
        server.await.unwrap();
    }
}
