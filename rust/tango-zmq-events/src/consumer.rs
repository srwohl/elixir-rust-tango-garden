//! The per-process ZMQ event consumer actor (docs/18 axis 3 §2 — the
//! `zeromq`-touching half of this crate; [`crate::wire`] stays socket-free).
//! One task owns exactly one event `SubSocket` and one heartbeat `SubSocket`
//! for the whole process (docs/18 decision 6, the cppTango `ZmqEventConsumer`
//! topology): every subscription — to any device, on any server — `connect`s
//! these same two sockets to a new publisher endpoint and adds a ZMQ topic
//! filter, never spawns a socket of its own. Commands arrive on an mpsc
//! channel; the actor is the sole owner of both sockets and never hands out
//! `&mut` access to them, so `zeromq`'s single-writer requirement holds by
//! construction (see the crate-level risk note on socket thread-affinity).
//!
//! Topic refcounting and decode context (which `EventKind`/IDL version a
//! topic's frames decode as) live in this actor, keyed by the literal topic
//! string a device's `ZmqEventSubscriptionChange` reply names — first
//! subscriber sets the wire `SUBSCRIBE` filter, last drop clears it. Each
//! subscription gets a [`SubscriptionId`] (a generational `slotmap` key) used
//! only to find its topic again on unsubscribe; the decoded payload itself is
//! *not* tagged with an id here; fan-out to N subscribers of one topic is a
//! single `tokio::sync::broadcast` channel (queue-drain model, docs/18 §5),
//! and each subscriber stamps its own id on the events it yields — see
//! `tango-client`'s `EventStream`, the only place that distinction matters.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use slotmap::{new_key_type, SlotMap};
use tokio::sync::{broadcast, mpsc, oneshot};
use zeromq::{Socket, SocketRecv, SubSocket, ZmqMessage};

use crate::wire::{self, EventKind, EventPayload};

new_key_type! {
    /// A generational key identifying one live subscription (docs/18
    /// decision 6). Used to find/remove a subscription's topic entry in
    /// O(1); carries no decoded data itself.
    pub struct SubscriptionId;
}

/// Depth of the actor's command queue — generous rather than tuned, matching
/// `tango-client::connection`'s `COMMAND_QUEUE_DEPTH` reasoning: subscribe/
/// unsubscribe are rare compared to event delivery, which never touches this
/// channel at all.
const COMMAND_QUEUE_DEPTH: usize = 256;

#[derive(Debug, Clone)]
pub enum ConsumerError {
    /// A `zeromq` `connect`/`subscribe`/`unsubscribe` call failed.
    Zmq(String),
    /// The actor task ended before this request completed.
    ActorGone,
}

struct TopicState {
    kind: EventKind,
    idl_version: u8,
    sender: broadcast::Sender<Arc<EventPayload>>,
    refcount: usize,
}

type SubscribeResult =
    Result<(SubscriptionId, broadcast::Receiver<Arc<EventPayload>>), ConsumerError>;

enum Command {
    Subscribe {
        event_endpoint: String,
        heartbeat_endpoint: String,
        topic: String,
        kind: EventKind,
        idl_version: u8,
        capacity: usize,
        reply: oneshot::Sender<SubscribeResult>,
    },
    Unsubscribe {
        id: SubscriptionId,
    },
}

struct Inner {
    tx: mpsc::Sender<Command>,
}

/// A cheap, clonable handle to the single process-wide consumer actor
/// (docs/18 decision 6). Cloning shares the same actor and its two sockets;
/// obtained through [`crate::consumer`]'s lazy spawn in real use (here: via
/// whatever process-global slot `tango-client`'s registry holds it in), not
/// constructed directly by callers.
#[derive(Clone)]
pub struct ConsumerHandle(Arc<Inner>);

impl ConsumerHandle {
    /// Spawn the actor: two fresh `SubSocket`s (no peers connected yet) and
    /// the command loop. Called once per process — see the module doc.
    pub fn spawn() -> Self {
        let event_sock = SubSocket::new();
        let heartbeat_sock = SubSocket::new();
        let (tx, rx) = mpsc::channel(COMMAND_QUEUE_DEPTH);
        tokio::spawn(run(event_sock, heartbeat_sock, rx));
        Self(Arc::new(Inner { tx }))
    }

    /// Ensure both sockets are `connect`ed to `event_endpoint`/
    /// `heartbeat_endpoint` (a no-op if a previous subscription already
    /// connected them — every server's endpoints are dialed at most once for
    /// the process lifetime), ensure the topic's ZMQ `SUBSCRIBE` filter is
    /// set (first subscriber only), and return a fresh
    /// [`SubscriptionId`] + broadcast receiver fanned out from every future
    /// decode of that topic.
    ///
    /// `kind`/`idl_version` select how this topic's data frames decode
    /// ([`wire::decode_payload`]); every subscription to the same topic
    /// string must agree on both (true by construction — a topic names one
    /// attribute's one event type at one negotiated IDL version).
    pub async fn subscribe(
        &self,
        event_endpoint: &str,
        heartbeat_endpoint: &str,
        topic: &str,
        kind: EventKind,
        idl_version: u8,
        capacity: usize,
    ) -> SubscribeResult {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.0
            .tx
            .send(Command::Subscribe {
                event_endpoint: event_endpoint.to_string(),
                heartbeat_endpoint: heartbeat_endpoint.to_string(),
                topic: topic.to_string(),
                kind,
                idl_version,
                capacity,
                reply: reply_tx,
            })
            .await
            .map_err(|_| ConsumerError::ActorGone)?;
        reply_rx.await.map_err(|_| ConsumerError::ActorGone)?
    }

    /// Drop this subscription: last subscriber of a topic clears its ZMQ
    /// filter. Fire-and-forget (`try_send`, no reply) so it can be called
    /// from a synchronous `Drop` impl (`tango-client`'s `EventStream`); a
    /// full command queue silently drops the request rather than blocking a
    /// destructor, same trade-off `EventSink`'s overflow policy documents in
    /// docs/18 §5 — losing an unsubscribe leaks one wire filter, never
    /// corrupts state.
    pub fn unsubscribe(&self, id: SubscriptionId) {
        let _ = self.0.tx.try_send(Command::Unsubscribe { id });
    }
}

/// The actor body: owns both sockets and all topic/subscriber bookkeeping.
/// Runs until every [`ConsumerHandle`] clone has dropped (the mpsc channel
/// closing is that signal) — in real use this is the process lifetime
/// (decision 6), so this exit path mostly matters for tests.
async fn run(
    mut event_sock: SubSocket,
    mut heartbeat_sock: SubSocket,
    mut rx: mpsc::Receiver<Command>,
) {
    let mut connected_event: HashSet<String> = HashSet::new();
    let mut connected_heartbeat: HashSet<String> = HashSet::new();
    let mut topics: HashMap<String, TopicState> = HashMap::new();
    let mut subs: SlotMap<SubscriptionId, String> = SlotMap::with_key();

    loop {
        tokio::select! {
            cmd = rx.recv() => {
                match cmd {
                    Some(Command::Subscribe {
                        event_endpoint,
                        heartbeat_endpoint,
                        topic,
                        kind,
                        idl_version,
                        capacity,
                        reply,
                    }) => {
                        let result = handle_subscribe(
                            &mut event_sock,
                            &mut heartbeat_sock,
                            &mut connected_event,
                            &mut connected_heartbeat,
                            &mut topics,
                            &mut subs,
                            event_endpoint,
                            heartbeat_endpoint,
                            topic,
                            kind,
                            idl_version,
                            capacity,
                        )
                        .await;
                        let _ = reply.send(result);
                    }
                    Some(Command::Unsubscribe { id }) => {
                        handle_unsubscribe(&mut event_sock, &mut topics, &mut subs, id).await;
                    }
                    None => return,
                }
            }
            msg = event_sock.recv() => {
                if let Ok(msg) = msg {
                    handle_event_message(&msg, &topics);
                }
                // A `zeromq` recv error here is a transient peer hiccup, not
                // something the whole process-wide actor should die from —
                // every other subscription, to every other server, must keep
                // running.
            }
            msg = heartbeat_sock.recv() => {
                // Heartbeat liveness tracking + loss-as-error-event is C8
                // scope (docs/18 task table); draining the socket here only
                // keeps its queue from growing unbounded in the meantime.
                let _ = msg;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_subscribe(
    event_sock: &mut SubSocket,
    heartbeat_sock: &mut SubSocket,
    connected_event: &mut HashSet<String>,
    connected_heartbeat: &mut HashSet<String>,
    topics: &mut HashMap<String, TopicState>,
    subs: &mut SlotMap<SubscriptionId, String>,
    event_endpoint: String,
    heartbeat_endpoint: String,
    topic: String,
    kind: EventKind,
    idl_version: u8,
    capacity: usize,
) -> SubscribeResult {
    if connected_event.insert(event_endpoint.clone()) {
        event_sock
            .connect(&event_endpoint)
            .await
            .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
    }
    if connected_heartbeat.insert(heartbeat_endpoint.clone()) {
        heartbeat_sock
            .connect(&heartbeat_endpoint)
            .await
            .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
    }

    if !topics.contains_key(&topic) {
        event_sock
            .subscribe(&topic)
            .await
            .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
        let (sender, _first_receiver) = broadcast::channel(capacity.max(1));
        topics.insert(
            topic.clone(),
            TopicState {
                kind,
                idl_version,
                sender,
                refcount: 0,
            },
        );
    }

    let state = topics
        .get_mut(&topic)
        .expect("just inserted or pre-existing");
    state.refcount += 1;
    let receiver = state.sender.subscribe();
    let id = subs.insert(topic);
    Ok((id, receiver))
}

async fn handle_unsubscribe(
    event_sock: &mut SubSocket,
    topics: &mut HashMap<String, TopicState>,
    subs: &mut SlotMap<SubscriptionId, String>,
    id: SubscriptionId,
) {
    let Some(topic) = subs.remove(id) else {
        return;
    };
    let Some(state) = topics.get_mut(&topic) else {
        return;
    };
    state.refcount -= 1;
    if state.refcount == 0 {
        topics.remove(&topic);
        let _ = event_sock.unsubscribe(&topic).await;
    }
}

/// Decode one multipart event message and fan it out to its topic's
/// subscribers, if any are still registered (a message for a topic whose
/// last subscriber just unsubscribed — the ZMQ filter clears asynchronously
/// — is dropped silently here, same as an unrecognized/undecodable frame).
fn handle_event_message(msg: &ZmqMessage, topics: &HashMap<String, TopicState>) {
    let frames: Vec<&[u8]> = (0..msg.len())
        .map(|i| msg.get(i).expect("index < len").as_ref())
        .collect();

    let Ok(wire::Frames::Event(event)) = wire::parse_frames(&frames) else {
        return;
    };
    let Some(state) = topics.get(&event.topic) else {
        return;
    };
    if let Ok(payload) = wire::decode_payload(
        state.kind,
        state.idl_version,
        event.call_info.call_is_except,
        event.body,
        event.order,
    ) {
        let _ = state.sender.send(Arc::new(payload));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr, CdrWriter};
    use tango_types::generated::{DevError, ErrSeverity, ZmqCallInfo};
    use zeromq::{PubSocket, SocketSend, ZmqMessage as Msg};

    fn call_info_bytes(order: ByteOrder, call_is_except: bool) -> Vec<u8> {
        let mut w = CdrWriter::with_order(order);
        ZmqCallInfo {
            version: 1,
            ctr: 1,
            method_name: "push_event".to_string(),
            oid: vec![],
            call_is_except,
        }
        .cdr_encode(&mut w);
        w.into_bytes()
    }

    fn double_scalar_event_bytes(order: ByteOrder, value: f64) -> Vec<u8> {
        use tango_types::generated::{
            AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, AttributeValue_5, TimeVal,
        };
        let av = AttributeValue_5 {
            value: AttrValUnion::ATT_DOUBLE(vec![value]),
            quality: AttrQuality::ATTR_VALID,
            data_format: AttrDataFormat::SCALAR,
            data_type: 5,
            time: TimeVal {
                tv_sec: 0,
                tv_usec: 0,
                tv_nsec: 0,
            },
            name: "double_scalar".to_string(),
            r_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
            err_list: vec![],
        };
        let mut w = CdrWriter::with_order(order);
        av.cdr_encode(&mut w);
        // Our encoder always emits two dummy words ahead of the real body
        // (module doc, `wire.rs`); either count decodes identically.
        let mut body = wire::DUMMY_PADDING_WORD.to_le_bytes().to_vec();
        body.extend(wire::DUMMY_PADDING_WORD.to_le_bytes());
        body.extend(w.into_bytes());
        body
    }

    /// End-to-end over real loopback ZMQ sockets (`zeromq`, no libzmq):
    /// a PUB publishes one `double_scalar.idl5_change` event and one
    /// heartbeat; the consumer actor, subscribed only to the event topic,
    /// decodes the event and delivers it through `subscribe`'s broadcast
    /// receiver. This is the live-`recv`/topic-filter/decode path the
    /// BEAM-fixture tests in `tests/wire.rs` (C6) never touch — those are
    /// pure decode, no socket at all.
    #[tokio::test]
    async fn subscribe_delivers_a_real_change_event_over_loopback() {
        let mut pub_sock = PubSocket::new();
        let bound = pub_sock.bind("tcp://127.0.0.1:0").await.unwrap();
        let event_endpoint = bound.to_string();

        let topic = "test/dev/1/double_scalar.idl5_change".to_string();
        let order = ByteOrder::Little;

        let handle = ConsumerHandle::spawn();
        let (id, mut rx) = handle
            .subscribe(
                &event_endpoint,
                &event_endpoint, // no real heartbeat publisher in this test
                &topic,
                EventKind::Change,
                5,
                16,
            )
            .await
            .expect("subscribe");

        // Give the SUB socket's connect+filter propagation a moment before
        // publishing — otherwise the message can race the subscription and
        // be dropped by ZMQ's own filtering, not a bug in our code.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let mut frame = Msg::from(topic.clone().into_bytes());
        frame.push_back(vec![if order == ByteOrder::Little { 1 } else { 0 }].into());
        frame.push_back(call_info_bytes(order, false).into());
        frame.push_back(double_scalar_event_bytes(order, 42.5).into());
        pub_sock.send(frame).await.unwrap();

        let payload = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("event delivered before timeout")
            .expect("broadcast recv");

        match &*payload {
            EventPayload::AttrValue5(av) => {
                assert_eq!(av.name, "double_scalar");
                match &av.value {
                    tango_types::generated::AttrValUnion::ATT_DOUBLE(v) => {
                        assert_eq!(v, &vec![42.5])
                    }
                    other => panic!("unexpected union variant: {other:?}"),
                }
            }
            other => panic!("unexpected payload: {other:?}"),
        }

        handle.unsubscribe(id);
    }

    #[tokio::test]
    async fn errors_decode_as_errors_regardless_of_kind() {
        let mut pub_sock = PubSocket::new();
        let bound = pub_sock.bind("tcp://127.0.0.1:0").await.unwrap();
        let event_endpoint = bound.to_string();

        let topic = "test/dev/1/double_scalar.idl5_change".to_string();
        let order = ByteOrder::Little;

        let handle = ConsumerHandle::spawn();
        let (_id, mut rx) = handle
            .subscribe(
                &event_endpoint,
                &event_endpoint,
                &topic,
                EventKind::Change,
                5,
                16,
            )
            .await
            .expect("subscribe");

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let errors = vec![DevError {
            reason: "API_AttrNotFound".to_string(),
            desc: "no such attribute".to_string(),
            origin: "test".to_string(),
            severity: ErrSeverity::ERR,
        }];
        let mut body_w = CdrWriter::with_order(order);
        errors.cdr_encode(&mut body_w);
        let mut body = wire::DUMMY_PADDING_WORD.to_le_bytes().to_vec();
        body.extend(wire::DUMMY_PADDING_WORD.to_le_bytes());
        body.extend(body_w.into_bytes());

        let mut frame = Msg::from(topic.into_bytes());
        frame.push_back(vec![1u8].into());
        frame.push_back(call_info_bytes(order, true).into());
        frame.push_back(body.into());
        pub_sock.send(frame).await.unwrap();

        let payload = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("event delivered before timeout")
            .expect("broadcast recv");
        match &*payload {
            EventPayload::Errors(errs) => {
                assert_eq!(errs.len(), 1);
                assert_eq!(errs[0].reason, "API_AttrNotFound");
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }
}
