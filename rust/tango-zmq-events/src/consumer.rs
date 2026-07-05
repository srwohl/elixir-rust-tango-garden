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
//! *not* tagged with an id here for the broadcast path; fan-out to N
//! subscribers of one topic is a single `tokio::sync::broadcast` channel
//! (queue-drain model, docs/18 §5), and each subscriber stamps its own id on
//! the events it yields — see `tango-client`'s `EventStream`. The large-array
//! "merged sink" path (docs/18 §5, C8) is different: a subscription can
//! instead hand this actor a plain `mpsc::Sender<SinkEvent>` it already
//! shares with other subscriptions, in which case the actor stamps the id
//! itself (there is no per-subscription receiver to do it downstream) and
//! `try_send`s straight into that shared channel — multi-producer inside one
//! actor, single consumer at the caller (`tango-client`'s `EventSink`).
//!
//! This actor also owns heartbeat liveness (C8): the heartbeat socket is
//! subscribed to each rendezvous's heartbeat topic the same refcounted way as
//! event topics, and a periodic tick checks every heartbeat topic's
//! last-seen time. A topic that goes quiet past `heartbeat_timeout` gets a
//! synthetic `EventPayload::Errors` (`API_EventTimeout`) fanned to every
//! subscriber of every event topic sharing that heartbeat channel — the same
//! path a real decode error/exception event takes, so callers do not need a
//! separate "am I still connected" API. This fires once per stale transition
//! (not once per tick) to avoid flooding a quiet consumer. Each
//! `HeartbeatState` tracks its own dependent event topics, so a stale tick
//! only has to fan out to that heartbeat channel's own topics rather than
//! scan every topic in the process.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use slotmap::{new_key_type, SlotMap};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior};
use zeromq::{Socket, SocketRecv, SubSocket, ZmqMessage};

use crate::wire::{self, EventKind, EventPayload};
use tango_types::generated::{DevError, ErrSeverity};

new_key_type! {
    /// A generational key identifying one live subscription (docs/18
    /// decision 6). Used to find/remove a subscription's topic entry in
    /// O(1); carries no decoded data itself.
    pub struct SubscriptionId;
}

/// Mint a fresh [`SubscriptionId`] with no actor-side subscription behind it
/// at all — backed by its own dedicated slotmap, entirely decoupled from any
/// running actor's `subs` table. `tango-client`'s stateless `subscribe_event`
/// (docs/18 C8 item 3) uses this to give a stream a stable public id
/// immediately, before its first connect attempt (and every retry/resubscribe
/// after) has even run: the actor-level subscription behind a stateless
/// stream is torn down and rebuilt across retries, but callers need one id
/// that stays constant for the stream's whole lifetime. Never pass a
/// detached id to a live actor's [`ConsumerHandle::unsubscribe`] — there is
/// nothing there for it to remove (a harmless no-op, not a corruption, since
/// `subs.remove` on an unknown key just returns `None`).
pub fn detached_subscription_id() -> SubscriptionId {
    static IDS: std::sync::OnceLock<std::sync::Mutex<SlotMap<SubscriptionId, ()>>> =
        std::sync::OnceLock::new();
    IDS.get_or_init(|| std::sync::Mutex::new(SlotMap::with_key()))
        .lock()
        .unwrap()
        .insert(())
}

/// Depth of the actor's command queue — generous rather than tuned, matching
/// `tango-client::connection`'s `COMMAND_QUEUE_DEPTH` reasoning: subscribe/
/// unsubscribe are rare compared to event delivery, which never touches this
/// channel at all.
const COMMAND_QUEUE_DEPTH: usize = 256;

/// How often the actor checks every heartbeat topic's last-seen time.
const HEARTBEAT_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Placeholder broadcast capacity for a topic created by `subscribe_into`
/// (sink mode never reads it) — only matters if a later `subscribe` shares
/// the same topic; see `handle_subscribe_into`.
const SINK_TOPIC_BROADCAST_CAPACITY: usize = 16;

/// A heartbeat topic silent for this long is considered lost. cppTango's own
/// default push period is 10s; this is 2x that — long enough that one slow
/// tick doesn't false-positive, short enough to notice a dead server
/// promptly (docs/18 "ergonomics over cppTango parity": no need to match
/// cppTango's own timeout constant exactly, only its behavior).
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(20);

/// The reason string cppTango's own client uses for a missed-event timeout,
/// reused here rather than inventing a new one so downstream error handling
/// keyed on `DevError::reason` behaves the same as against a real server.
/// `pub`: `tango-client`'s stateless `subscribe_event` (docs/18 C8 item 3)
/// matches on this same reason to detect "no longer receiving events" and
/// trigger its own resubscribe, rather than duplicating the string.
pub const HEARTBEAT_TIMEOUT_REASON: &str = "API_EventTimeout";

#[derive(Debug, Clone)]
pub enum ConsumerError {
    /// A `zeromq` `connect`/`subscribe`/`unsubscribe` call failed.
    Zmq(String),
    /// The actor task ended before this request completed.
    ActorGone,
}

/// One event delivered into a caller-provided sink channel (docs/18 §5's
/// "merged sink" for the large-array case): the decoded payload, the
/// [`SubscriptionId`] that produced it (stamped by the actor itself here,
/// unlike the broadcast path — see the module doc), and the device/attribute
/// name it came from (`Arc<str>` — set once at subscribe time by
/// `tango-client` and cheaply cloned per delivered event rather than parsed
/// or reconstructed here).
#[derive(Debug, Clone)]
pub struct SinkEvent {
    pub id: SubscriptionId,
    pub device: Arc<str>,
    pub attr_name: Arc<str>,
    pub payload: Arc<EventPayload>,
}

struct SinkTarget {
    id: SubscriptionId,
    device: Arc<str>,
    attr_name: Arc<str>,
    tx: mpsc::Sender<SinkEvent>,
    missed: Arc<AtomicU64>,
}

struct TopicState {
    kind: EventKind,
    idl_version: u8,
    heartbeat_topic: String,
    sender: broadcast::Sender<Arc<EventPayload>>,
    sink_targets: Vec<SinkTarget>,
    refcount: usize,
}

struct HeartbeatState {
    refcount: usize,
    last_seen: Instant,
    /// Set once a stale tick has already fanned out the synthetic timeout
    /// event for this topic; cleared the moment a real heartbeat arrives
    /// again, so a single outage is reported exactly once.
    reported_stale: bool,
    /// Every event topic currently relying on this heartbeat channel — lets
    /// a stale tick fan out to just this channel's own topics instead of
    /// scanning every topic in the process.
    dependent_topics: HashSet<String>,
}

type SubscribeResult =
    Result<(SubscriptionId, broadcast::Receiver<Arc<EventPayload>>), ConsumerError>;
type SubscribeIntoResult = Result<SubscriptionId, ConsumerError>;

/// Everything a subscribe request needs to locate/create its topic, common
/// to both the broadcast (`Subscribe`) and merged-sink (`SubscribeInto`)
/// commands.
struct Rendezvous {
    event_endpoint: String,
    heartbeat_endpoint: String,
    heartbeat_topic: String,
    topic: String,
    kind: EventKind,
    idl_version: u8,
}

impl Rendezvous {
    /// Built once here and shared by `ConsumerHandle::subscribe`/
    /// `subscribe_into`, which otherwise hand-build an identical struct
    /// literal from the same six `&str`/`EventKind`/`u8` parameters.
    fn new(
        event_endpoint: &str,
        heartbeat_endpoint: &str,
        heartbeat_topic: &str,
        topic: &str,
        kind: EventKind,
        idl_version: u8,
    ) -> Self {
        Self {
            event_endpoint: event_endpoint.to_string(),
            heartbeat_endpoint: heartbeat_endpoint.to_string(),
            heartbeat_topic: heartbeat_topic.to_string(),
            topic: topic.to_string(),
            kind,
            idl_version,
        }
    }
}

/// A merged-sink subscription's delivery target, bundled into one command
/// field rather than four (`device`, `attr_name`, `tx`, `missed`) to keep
/// `handle_subscribe_into`'s parameter count down.
struct SinkTargetInput {
    device: Arc<str>,
    attr_name: Arc<str>,
    tx: mpsc::Sender<SinkEvent>,
    missed: Arc<AtomicU64>,
}

enum Command {
    Subscribe {
        rendezvous: Rendezvous,
        capacity: usize,
        reply: oneshot::Sender<SubscribeResult>,
    },
    SubscribeInto {
        rendezvous: Rendezvous,
        target: SinkTargetInput,
        reply: oneshot::Sender<SubscribeIntoResult>,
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
    /// Spawn the actor with [`DEFAULT_HEARTBEAT_TIMEOUT`]. Called once per
    /// process — see the module doc.
    pub fn spawn() -> Self {
        Self::spawn_with_heartbeat_timeout(DEFAULT_HEARTBEAT_TIMEOUT)
    }

    /// Like [`Self::spawn`] with an explicit heartbeat-loss timeout — the
    /// seam tests use to observe a stale heartbeat without waiting out the
    /// real default (paired with `tokio::time::pause`/`advance`).
    pub fn spawn_with_heartbeat_timeout(heartbeat_timeout: Duration) -> Self {
        let sockets = Sockets {
            event: SubSocket::new(),
            heartbeat: SubSocket::new(),
            connected_event: HashSet::new(),
            connected_heartbeat: HashSet::new(),
        };
        let (tx, rx) = mpsc::channel(COMMAND_QUEUE_DEPTH);
        tokio::spawn(run(sockets, rx, heartbeat_timeout));
        Self(Arc::new(Inner { tx }))
    }

    /// Ensure both sockets are `connect`ed to `event_endpoint`/
    /// `heartbeat_endpoint` (a no-op if a previous subscription already
    /// connected them — every server's endpoints are dialed at most once for
    /// the process lifetime), ensure the event topic's and heartbeat topic's
    /// ZMQ `SUBSCRIBE` filters are set (first subscriber only, each
    /// refcounted independently), and return a fresh [`SubscriptionId`] +
    /// broadcast receiver fanned out from every future decode of that event
    /// topic — including any synthetic heartbeat-loss error.
    ///
    /// `kind`/`idl_version` select how this topic's data frames decode
    /// ([`wire::decode_payload`]); every subscription to the same topic
    /// string must agree on both (true by construction — a topic names one
    /// attribute's one event type at one negotiated IDL version).
    #[allow(clippy::too_many_arguments)]
    pub async fn subscribe(
        &self,
        event_endpoint: &str,
        heartbeat_endpoint: &str,
        heartbeat_topic: &str,
        topic: &str,
        kind: EventKind,
        idl_version: u8,
        capacity: usize,
    ) -> SubscribeResult {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.0
            .tx
            .send(Command::Subscribe {
                rendezvous: Rendezvous::new(
                    event_endpoint,
                    heartbeat_endpoint,
                    heartbeat_topic,
                    topic,
                    kind,
                    idl_version,
                ),
                capacity,
                reply: reply_tx,
            })
            .await
            .map_err(|_| ConsumerError::ActorGone)?;
        reply_rx.await.map_err(|_| ConsumerError::ActorGone)?
    }

    /// Like [`Self::subscribe`], but instead of a dedicated broadcast
    /// receiver, every decode of this topic (including heartbeat-loss) is
    /// `try_send`'d — tagged with the returned id and the `device`/
    /// `attr_name` this subscription named — into `tx`, a channel the caller
    /// already shares across many subscriptions (docs/18 §5's merged
    /// `EventSink`). A full or closed `tx` increments `missed` rather than
    /// blocking this actor, which is also carrying every other
    /// subscription's delivery and the heartbeat check.
    #[allow(clippy::too_many_arguments)]
    pub async fn subscribe_into(
        &self,
        event_endpoint: &str,
        heartbeat_endpoint: &str,
        heartbeat_topic: &str,
        topic: &str,
        kind: EventKind,
        idl_version: u8,
        device: Arc<str>,
        attr_name: Arc<str>,
        tx: mpsc::Sender<SinkEvent>,
        missed: Arc<AtomicU64>,
    ) -> SubscribeIntoResult {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.0
            .tx
            .send(Command::SubscribeInto {
                rendezvous: Rendezvous::new(
                    event_endpoint,
                    heartbeat_endpoint,
                    heartbeat_topic,
                    topic,
                    kind,
                    idl_version,
                ),
                target: SinkTargetInput {
                    device,
                    attr_name,
                    tx,
                    missed,
                },
                reply: reply_tx,
            })
            .await
            .map_err(|_| ConsumerError::ActorGone)?;
        reply_rx.await.map_err(|_| ConsumerError::ActorGone)?
    }

    /// Drop this subscription: last subscriber of a topic clears its ZMQ
    /// filter (and, if no other event topic shares its heartbeat channel,
    /// that filter too). Fire-and-forget (`try_send`, no reply) so it can be
    /// called from a synchronous `Drop` impl (`tango-client`'s
    /// `EventStream`/`EventSink`); a full command queue silently drops the
    /// request rather than blocking a destructor, same trade-off
    /// `EventSink`'s overflow policy documents in docs/18 §5 — losing an
    /// unsubscribe leaks one wire filter, never corrupts state.
    pub fn unsubscribe(&self, id: SubscriptionId) {
        let _ = self.0.tx.try_send(Command::Unsubscribe { id });
    }
}

/// The two ZMQ `SubSocket`s and which endpoints they have already
/// `connect`ed to (dialing an endpoint twice is a wasted round trip, not an
/// error, but there's no reason to make it). Bundled into one struct so the
/// functions below take one parameter for "the sockets" instead of four —
/// nothing here ever hands out a sub-borrow that would fight the borrow
/// checker across a call boundary, so, unlike `topics`/`heartbeats`/`subs`
/// (see `ensure_rendezvous`), this bundling is free.
struct Sockets {
    event: SubSocket,
    heartbeat: SubSocket,
    connected_event: HashSet<String>,
    connected_heartbeat: HashSet<String>,
}

impl Sockets {
    async fn ensure_connected(&mut self, r: &Rendezvous) -> Result<(), ConsumerError> {
        // Check before cloning: most calls are a subsequent subscription to
        // an already-connected server (many attributes share one device's
        // admin endpoints), so the common case should not pay for a
        // `String` clone destined to be immediately dropped by `insert`.
        if !self.connected_event.contains(&r.event_endpoint) {
            self.event
                .connect(&r.event_endpoint)
                .await
                .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
            self.connected_event.insert(r.event_endpoint.clone());
        }
        if !self.connected_heartbeat.contains(&r.heartbeat_endpoint) {
            self.heartbeat
                .connect(&r.heartbeat_endpoint)
                .await
                .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
            self.connected_heartbeat
                .insert(r.heartbeat_endpoint.clone());
        }
        Ok(())
    }
}

/// The actor body: owns both sockets and all topic/subscriber bookkeeping.
/// Runs until every [`ConsumerHandle`] clone has dropped (the mpsc channel
/// closing is that signal) — in real use this is the process lifetime
/// (decision 6), so this exit path mostly matters for tests.
async fn run(mut sockets: Sockets, mut rx: mpsc::Receiver<Command>, heartbeat_timeout: Duration) {
    let mut topics: HashMap<String, TopicState> = HashMap::new();
    let mut heartbeats: HashMap<String, HeartbeatState> = HashMap::new();
    let mut subs: SlotMap<SubscriptionId, String> = SlotMap::with_key();

    let mut ticker = tokio::time::interval(HEARTBEAT_CHECK_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            cmd = rx.recv() => {
                match cmd {
                    Some(Command::Subscribe { rendezvous, capacity, reply }) => {
                        let result = handle_subscribe(
                            &mut sockets,
                            &mut topics,
                            &mut heartbeats,
                            &mut subs,
                            rendezvous,
                            capacity,
                        )
                        .await;
                        let _ = reply.send(result);
                    }
                    Some(Command::SubscribeInto { rendezvous, target, reply }) => {
                        let result = handle_subscribe_into(
                            &mut sockets,
                            &mut topics,
                            &mut heartbeats,
                            &mut subs,
                            rendezvous,
                            target,
                        )
                        .await;
                        let _ = reply.send(result);
                    }
                    Some(Command::Unsubscribe { id }) => {
                        handle_unsubscribe(&mut sockets, &mut topics, &mut heartbeats, &mut subs, id).await;
                    }
                    None => return,
                }
            }
            msg = sockets.event.recv() => {
                if let Ok(msg) = msg {
                    handle_event_message(&msg, &topics);
                }
                // A `zeromq` recv error here is a transient peer hiccup, not
                // something the whole process-wide actor should die from —
                // every other subscription, to every other server, must keep
                // running.
            }
            msg = sockets.heartbeat.recv() => {
                if let Ok(msg) = msg {
                    handle_heartbeat_message(&msg, &mut heartbeats);
                }
            }
            _ = ticker.tick() => {
                check_heartbeats(&mut heartbeats, &topics, heartbeat_timeout);
            }
        }
    }
}

/// Ensure this rendezvous's heartbeat topic has a live ZMQ `SUBSCRIBE`
/// filter (creating its `HeartbeatState` at refcount 0 if this is the first
/// caller) and bump its refcount — every caller of `ensure_event_topic`
/// below also depends on a heartbeat channel, so bumping happens here,
/// once, rather than being left to each of *its* callers.
async fn ensure_heartbeat_topic(
    sockets: &mut Sockets,
    heartbeats: &mut HashMap<String, HeartbeatState>,
    heartbeat_topic: &str,
) -> Result<(), ConsumerError> {
    if !heartbeats.contains_key(heartbeat_topic) {
        sockets
            .heartbeat
            .subscribe(heartbeat_topic)
            .await
            .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
        heartbeats.insert(
            heartbeat_topic.to_string(),
            HeartbeatState {
                refcount: 0,
                last_seen: Instant::now(),
                reported_stale: false,
                dependent_topics: HashSet::new(),
            },
        );
    }
    heartbeats.get_mut(heartbeat_topic).unwrap().refcount += 1;
    Ok(())
}

/// Ensure this rendezvous's event topic has a live ZMQ `SUBSCRIBE` filter
/// (creating its `TopicState` at refcount 0 if this is the first caller,
/// and registering it against its heartbeat channel's `dependent_topics`),
/// bump its refcount, and return it — shared by both `handle_subscribe` and
/// `handle_subscribe_into`, which otherwise only differ in what they do
/// with the resulting `TopicState`.
///
/// Returns a sub-borrow of `topics` (tied to lifetime `'t`), which is why
/// `topics` stays its own parameter rather than folding into a bundled
/// "state" struct the way `Sockets` did above: a function returning a
/// sub-borrow of one of its `&mut` parameters keeps that parameter borrowed
/// for as long as the reference lives, which would block a caller's later
/// `subs.insert(..)` if `subs` were bundled into the same struct even
/// though it is a disjoint field. Passing `topics`/`heartbeats`/`subs` as
/// separate `&mut` parameters keeps that disjointness visible to the borrow
/// checker.
async fn ensure_event_topic<'t>(
    sockets: &mut Sockets,
    topics: &'t mut HashMap<String, TopicState>,
    heartbeats: &mut HashMap<String, HeartbeatState>,
    r: &Rendezvous,
    broadcast_capacity: usize,
) -> Result<&'t mut TopicState, ConsumerError> {
    if !topics.contains_key(&r.topic) {
        sockets
            .event
            .subscribe(&r.topic)
            .await
            .map_err(|e| ConsumerError::Zmq(e.to_string()))?;
        // Sized by whichever caller creates this topic first — a later
        // `subscribe`/`subscribe_into` of the same topic shares it, same as
        // a real ZMQ SUB fan-out sharing one upstream channel would
        // (documented on `ConsumerHandle::subscribe`).
        let (sender, _first_receiver) = broadcast::channel(broadcast_capacity.max(1));
        topics.insert(
            r.topic.clone(),
            TopicState {
                kind: r.kind,
                idl_version: r.idl_version,
                heartbeat_topic: r.heartbeat_topic.clone(),
                sender,
                sink_targets: Vec::new(),
                refcount: 0,
            },
        );
        heartbeats
            .get_mut(&r.heartbeat_topic)
            .expect("ensure_heartbeat_topic already ran for this rendezvous")
            .dependent_topics
            .insert(r.topic.clone());
    }

    let state = topics
        .get_mut(&r.topic)
        .expect("just inserted or pre-existing");
    state.refcount += 1;
    Ok(state)
}

async fn handle_subscribe(
    sockets: &mut Sockets,
    topics: &mut HashMap<String, TopicState>,
    heartbeats: &mut HashMap<String, HeartbeatState>,
    subs: &mut SlotMap<SubscriptionId, String>,
    rendezvous: Rendezvous,
    capacity: usize,
) -> SubscribeResult {
    sockets.ensure_connected(&rendezvous).await?;
    ensure_heartbeat_topic(sockets, heartbeats, &rendezvous.heartbeat_topic).await?;
    let state = ensure_event_topic(sockets, topics, heartbeats, &rendezvous, capacity).await?;

    let receiver = state.sender.subscribe();
    let id = subs.insert(rendezvous.topic);
    Ok((id, receiver))
}

async fn handle_subscribe_into(
    sockets: &mut Sockets,
    topics: &mut HashMap<String, TopicState>,
    heartbeats: &mut HashMap<String, HeartbeatState>,
    subs: &mut SlotMap<SubscriptionId, String>,
    rendezvous: Rendezvous,
    target: SinkTargetInput,
) -> SubscribeIntoResult {
    sockets.ensure_connected(&rendezvous).await?;
    ensure_heartbeat_topic(sockets, heartbeats, &rendezvous.heartbeat_topic).await?;
    // A sink-mode subscription never reads its topic's broadcast channel
    // (delivery goes straight to `target.tx` below), so this capacity is
    // only ever used if some *other*, broadcast-mode subscription later
    // shares this same topic and creates it after this call already did.
    let state = ensure_event_topic(
        sockets,
        topics,
        heartbeats,
        &rendezvous,
        SINK_TOPIC_BROADCAST_CAPACITY,
    )
    .await?;

    let id = subs.insert(rendezvous.topic);
    state.sink_targets.push(SinkTarget {
        id,
        device: target.device,
        attr_name: target.attr_name,
        tx: target.tx,
        missed: target.missed,
    });
    Ok(id)
}

async fn handle_unsubscribe(
    sockets: &mut Sockets,
    topics: &mut HashMap<String, TopicState>,
    heartbeats: &mut HashMap<String, HeartbeatState>,
    subs: &mut SlotMap<SubscriptionId, String>,
    id: SubscriptionId,
) {
    let Some(topic) = subs.remove(id) else {
        return;
    };
    let Some(state) = topics.get_mut(&topic) else {
        return;
    };
    state.sink_targets.retain(|t| t.id != id);
    state.refcount -= 1;

    let heartbeat_topic = state.heartbeat_topic.clone();
    if state.refcount == 0 {
        topics.remove(&topic);
        let _ = sockets.event.unsubscribe(&topic).await;
        if let Some(hb) = heartbeats.get_mut(&heartbeat_topic) {
            hb.dependent_topics.remove(&topic);
        }
    }

    if let Some(hb) = heartbeats.get_mut(&heartbeat_topic) {
        hb.refcount -= 1;
        if hb.refcount == 0 {
            heartbeats.remove(&heartbeat_topic);
            let _ = sockets.heartbeat.unsubscribe(&heartbeat_topic).await;
        }
    }
}

/// Every multipart message this actor ever receives is a heartbeat (3
/// frames) or an event (4 frames) — see `wire.rs`'s module doc — so 4 stack
/// slots always suffice; no case needs a heap-allocated `Vec` per message.
const MAX_FRAMES: usize = 4;

/// A `ZmqMessage`'s parts as plain byte-slice frames, ready for
/// [`wire::parse_frames`] — shared by [`handle_event_message`] and
/// [`handle_heartbeat_message`], the only two callers that ever need to
/// look inside a raw multipart message. Returns frames in a fixed-size stack
/// array plus the real count, rather than a `Vec`: this runs on every single
/// message the actor receives, so avoiding a heap allocation here matters at
/// event rate (unlike the one-shot subscribe/unsubscribe paths elsewhere in
/// this file, which can afford to allocate).
fn zmq_frames(msg: &ZmqMessage) -> ([&[u8]; MAX_FRAMES], usize) {
    let len = msg.len().min(MAX_FRAMES);
    let mut frames: [&[u8]; MAX_FRAMES] = [&[]; MAX_FRAMES];
    for (i, slot) in frames.iter_mut().enumerate().take(len) {
        *slot = msg.get(i).expect("index < len").as_ref();
    }
    (frames, len)
}

/// Decode one multipart event message and fan it out to its topic's
/// subscribers, if any are still registered (a message for a topic whose
/// last subscriber just unsubscribed — the ZMQ filter clears asynchronously
/// — is dropped silently here, same as an unrecognized/undecodable frame).
fn handle_event_message(msg: &ZmqMessage, topics: &HashMap<String, TopicState>) {
    let (frames, len) = zmq_frames(msg);

    let Ok(wire::Frames::Event(event)) = wire::parse_frames(&frames[..len]) else {
        return;
    };
    let Some(state) = topics.get(event.topic) else {
        return;
    };
    if let Ok(payload) = wire::decode_payload(
        state.kind,
        state.idl_version,
        event.call_info.call_is_except,
        event.body,
        event.order,
    ) {
        dispatch_payload(state, Arc::new(payload));
    }
}

/// Send one decoded payload to every subscriber of a topic — both the
/// broadcast fan-out (existing `EventStream`s) and any merged-sink targets
/// (`EventSink`s), stamping each sink delivery with its own subscriber id
/// and device/attr_name (both `Arc<str>` clones — a refcount bump, not an
/// allocation) and counting a full/closed channel as `missed` rather than
/// blocking.
fn dispatch_payload(state: &TopicState, payload: Arc<EventPayload>) {
    let _ = state.sender.send(Arc::clone(&payload));
    for target in &state.sink_targets {
        if target
            .tx
            .try_send(SinkEvent {
                id: target.id,
                device: Arc::clone(&target.device),
                attr_name: Arc::clone(&target.attr_name),
                payload: Arc::clone(&payload),
            })
            .is_err()
        {
            target.missed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn handle_heartbeat_message(msg: &ZmqMessage, heartbeats: &mut HashMap<String, HeartbeatState>) {
    let (frames, len) = zmq_frames(msg);
    let Ok(wire::Frames::Heartbeat(hb)) = wire::parse_frames(&frames[..len]) else {
        return;
    };
    if let Some(state) = heartbeats.get_mut(hb.topic) {
        state.last_seen = Instant::now();
        state.reported_stale = false;
    }
}

/// Fan a synthetic `API_EventTimeout` error to every subscriber (broadcast
/// and sink) of every event topic sharing `heartbeat_topic` — the same path
/// a real decode exception takes (docs/18 §5: "consumers learn about
/// staleness the same way cppTango callbacks do").
fn timeout_payload() -> Arc<EventPayload> {
    Arc::new(EventPayload::Errors(vec![DevError {
        reason: HEARTBEAT_TIMEOUT_REASON.to_string(),
        desc: "no heartbeat received within the timeout".to_string(),
        origin: "tango-zmq-events::consumer".to_string(),
        severity: ErrSeverity::ERR,
    }]))
}

fn check_heartbeats(
    heartbeats: &mut HashMap<String, HeartbeatState>,
    topics: &HashMap<String, TopicState>,
    heartbeat_timeout: Duration,
) {
    for hb in heartbeats.values_mut() {
        if hb.reported_stale || hb.last_seen.elapsed() <= heartbeat_timeout {
            continue;
        }
        hb.reported_stale = true;
        let payload = timeout_payload();
        // Only this heartbeat channel's own topics, not every topic in the
        // process — see `HeartbeatState::dependent_topics`.
        for topic in &hb.dependent_topics {
            if let Some(state) = topics.get(topic) {
                dispatch_payload(state, Arc::clone(&payload));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr, CdrWriter};
    use tango_types::generated::ZmqCallInfo;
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
                "test/dev/1.heartbeat",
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
                "test/dev/1.heartbeat",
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

    /// The merged-sink path (docs/18 §5, C8): two different topics on the
    /// same PUB socket, subscribed via `subscribe_into` with a shared
    /// `mpsc::Sender`, land in the same channel each tagged with its own
    /// `SubscriptionId` and device/attr_name — the "N attributes, one drain
    /// loop" shape `EventSink` is for.
    #[tokio::test]
    async fn subscribe_into_shares_one_channel_across_two_topics() {
        let mut pub_sock = PubSocket::new();
        let bound = pub_sock.bind("tcp://127.0.0.1:0").await.unwrap();
        let event_endpoint = bound.to_string();
        let order = ByteOrder::Little;

        let handle = ConsumerHandle::spawn();
        let (tx, mut rx) = mpsc::channel(16);
        let missed = Arc::new(AtomicU64::new(0));

        let id_a = handle
            .subscribe_into(
                &event_endpoint,
                &event_endpoint,
                "test/dev/1.heartbeat",
                "test/dev/1/double_scalar.idl5_change",
                EventKind::Change,
                5,
                Arc::from("test/dev/1"),
                Arc::from("double_scalar"),
                tx.clone(),
                Arc::clone(&missed),
            )
            .await
            .expect("subscribe_into a");
        let id_b = handle
            .subscribe_into(
                &event_endpoint,
                &event_endpoint,
                "test/dev/2.heartbeat",
                "test/dev/2/double_scalar.idl5_change",
                EventKind::Change,
                5,
                Arc::from("test/dev/2"),
                Arc::from("double_scalar"),
                tx.clone(),
                Arc::clone(&missed),
            )
            .await
            .expect("subscribe_into b");
        assert_ne!(id_a, id_b);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        for (topic, value) in [
            ("test/dev/1/double_scalar.idl5_change", 1.0),
            ("test/dev/2/double_scalar.idl5_change", 2.0),
        ] {
            let mut frame = Msg::from(topic.to_string().into_bytes());
            frame.push_back(vec![1u8].into());
            frame.push_back(call_info_bytes(order, false).into());
            frame.push_back(double_scalar_event_bytes(order, value).into());
            pub_sock.send(frame).await.unwrap();
        }

        let mut seen = HashMap::new();
        for _ in 0..2 {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("event delivered before timeout")
                .expect("mpsc recv");
            seen.insert(ev.id, ev);
        }

        assert_eq!(&*seen[&id_a].device, "test/dev/1");
        assert_eq!(&*seen[&id_b].device, "test/dev/2");
        assert_eq!(&*seen[&id_a].attr_name, "double_scalar");
        assert_eq!(missed.load(Ordering::Relaxed), 0);
    }

    /// C8's heartbeat-loss requirement: a subscription whose heartbeat topic
    /// never publishes anything gets a synthetic `API_EventTimeout` error
    /// once the heartbeat timeout elapses — surfaced through the same
    /// broadcast receiver a real event would use. Uses paused virtual time
    /// (`start_paused`) so the test does not actually wait out the timeout;
    /// `zeromq`'s socket readiness is IO-driven, not timer-driven, so pausing
    /// `tokio::time` does not affect the publish/subscribe exchange below.
    #[tokio::test(start_paused = true)]
    async fn heartbeat_loss_surfaces_as_a_synthetic_error_event() {
        let mut pub_sock = PubSocket::new();
        let bound = pub_sock.bind("tcp://127.0.0.1:0").await.unwrap();
        let event_endpoint = bound.to_string();

        let topic = "test/dev/1/double_scalar.idl5_change".to_string();

        let handle = ConsumerHandle::spawn_with_heartbeat_timeout(Duration::from_secs(5));
        let (_id, mut rx) = handle
            .subscribe(
                &event_endpoint,
                &event_endpoint,
                "test/dev/1.heartbeat",
                &topic,
                EventKind::Change,
                5,
                16,
            )
            .await
            .expect("subscribe");

        // No heartbeat is ever published. Advance past the timeout and the
        // periodic check tick; the actor's own event loop runs as virtual
        // time advances because `tokio::time::advance` polls pending tasks.
        tokio::time::advance(Duration::from_secs(6)).await;

        let payload = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("timeout event delivered")
            .expect("broadcast recv");
        match &*payload {
            EventPayload::Errors(errs) => {
                assert_eq!(errs.len(), 1);
                assert_eq!(errs[0].reason, "API_EventTimeout");
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }
}
