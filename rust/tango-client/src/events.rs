//! docs/18 axis 2 "events.rs": the `subscribe_event` API, the admin
//! `ZmqEventSubscriptionChange` rendezvous, and [`EventStream`] — the
//! queue-drain model (docs/18 §5) over the single process-wide consumer
//! actor ([`crate::registry::consumer_handle`], docs/18 decision 6). This
//! file is the only place in `tango-client` that knows about
//! `tango-zmq-events`; ops files never subscribe to anything themselves.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use futures_core::Stream;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use tango_types::canonical::{self, Attribute, AttributeConfig};
use tango_types::generated::{
    AttDataReady, AttributeValue, AttributeValue_3, DevError, DevFailed, DevIntrChange,
    DevPipeData, ErrSeverity, TangoAny,
};
pub use tango_zmq_events::consumer::SubscriptionId;
pub use tango_zmq_events::consumer::HEARTBEAT_TIMEOUT_REASON;
use tango_zmq_events::consumer::{ConsumerError, ConsumerHandle};
pub use tango_zmq_events::wire::EventKind as EventType;
use tango_zmq_events::wire::EventPayload;

use crate::admin::{AdminError, AdminOpError};
use crate::device_proxy::{DeviceProxy, InvokeError};
use crate::registry;

/// A failure subscribing to a device event: reaching this device's name or
/// admin device can fail (see [`AdminOpError`]), the `ZmqEventSubscriptionChange`
/// reply can be a shape this client does not recognize, or the process-wide
/// consumer actor can fail to `connect`/`subscribe` its ZMQ sockets.
#[derive(Debug, Clone)]
pub enum EventError {
    Admin(AdminError),
    Invoke(InvokeError),
    /// `ZmqEventSubscriptionChange` answered with something other than a
    /// `DevVarLongStringArray` — a protocol violation, not indexed into.
    UnexpectedReply(TangoAny),
    /// The reply's `svalue` did not have the `[heartbeat, event, ...,
    /// topic, channel]` shape docs/04 documents.
    MalformedRendezvous(Vec<String>),
    Consumer(ConsumerError),
}

impl From<AdminOpError> for EventError {
    fn from(e: AdminOpError) -> Self {
        match e {
            AdminOpError::Admin(e) => EventError::Admin(e),
            AdminOpError::Invoke(e) => EventError::Invoke(e),
            AdminOpError::UnexpectedReply(v) => EventError::UnexpectedReply(v),
        }
    }
}

impl From<ConsumerError> for EventError {
    fn from(e: ConsumerError) -> Self {
        EventError::Consumer(e)
    }
}

/// One decoded event payload, lifted to the same canonical shapes the rest
/// of this crate uses where a lossless, infallible lift exists (docs/18
/// "ergonomics over cppTango parity"). `AttrValue3`/`AttrValue2` are legacy
/// carriers this crate has no canonical projection guaranteed to succeed
/// for (see `ops/attribute.rs`'s fallible `lift_AttributeValue_3`/`_2`), so
/// they stay in their wire shape rather than making every event lookup
/// fallible for a path a modern (`>= Device_4`) server never takes.
#[derive(Debug, Clone)]
pub enum EventValue {
    Attribute(Attribute),
    AttributeValue3(AttributeValue_3),
    AttributeValue2(AttributeValue),
    Config(Box<AttributeConfig>),
    DataReady(AttDataReady),
    InterfaceChange(DevIntrChange),
    Pipe(DevPipeData),
    Errors(DevFailed),
}

fn lift_payload(payload: &EventPayload) -> EventValue {
    match payload {
        EventPayload::AttrValue5(v) => EventValue::Attribute(canonical::lift_AttributeValue_5(v)),
        EventPayload::AttrValue4(v) => EventValue::Attribute(canonical::lift_AttributeValue_4(v)),
        EventPayload::AttrValue3(v) => EventValue::AttributeValue3(v.clone()),
        EventPayload::AttrValue2(v) => EventValue::AttributeValue2(v.clone()),
        EventPayload::AttrConf5(v) => {
            EventValue::Config(Box::new(canonical::lift_AttributeConfig_5(v)))
        }
        EventPayload::AttrConf3(v) => {
            EventValue::Config(Box::new(canonical::lift_AttributeConfig_3(v)))
        }
        EventPayload::AttrConf2(v) => {
            EventValue::Config(Box::new(canonical::lift_AttributeConfig_2(v)))
        }
        EventPayload::DataReady(v) => EventValue::DataReady(v.clone()),
        EventPayload::InterfaceChange(v) => EventValue::InterfaceChange(v.clone()),
        EventPayload::Pipe(v) => EventValue::Pipe(v.clone()),
        EventPayload::Errors(errs) => EventValue::Errors(DevFailed {
            errors: errs.clone(),
        }),
    }
}

/// One event as delivered to a caller: the payload plus the
/// [`SubscriptionId`] of the [`EventStream`] that yielded it (docs/18
/// decision 6 — stamped by the stream itself at consumption time, not by
/// the shared actor; see `tango-zmq-events::consumer`'s module doc for why
/// N subscribers of one topic can share a single broadcast channel and
/// still each report their own id), and the device/attribute this stream
/// was subscribed to — stamped uniformly on every variant, including
/// `Errors` (a real device exception *or* this stream's own synthetic
/// heartbeat-loss timeout) and the other name-less payloads, so an error
/// event can always be traced to its attribute without a caller-side
/// `SubscriptionId` side-table (cppTango's own `EventData` carries both on
/// every event, error or not — docs/18 C8).
#[derive(Debug, Clone)]
pub struct Event {
    pub id: SubscriptionId,
    pub device: Arc<str>,
    pub attr_name: Arc<str>,
    pub value: EventValue,
}

/// The result of a non-blocking drain (docs/18 §5's "pull mode") — shared by
/// both [`EventStream::drain`] and [`EventSink::drain`]: every event
/// buffered since the last call, plus how many were dropped by the
/// overflow policy since then (the broadcast ring's drop-oldest for a
/// stream, a full merged channel's drop-and-count for a sink).
#[derive(Debug, Clone)]
pub struct Drained {
    pub events: Vec<Event>,
    pub missed: u64,
}

/// Shared by [`EventStream::for_each_drained`]/[`EventSink::for_each_drained`]:
/// invoke `f` once per buffered event and return the missed count, so
/// "drain, then loop calling f" is written once rather than twice.
fn run_each(drained: Drained, mut f: impl FnMut(Event)) -> u64 {
    for ev in drained.events {
        f(ev);
    }
    drained.missed
}

/// One subscription's event stream — cppTango's push (`CallBack`) and pull
/// (`event_queue_size`/`get_events`) modes collapsed into a single type
/// (docs/18 §5): `next().await` is push mode, `drain()` is pull mode.
/// Dropping this stream unsubscribes (last subscriber of a topic clears the
/// ZMQ filter — [`tango_zmq_events::consumer::ConsumerHandle::unsubscribe`]).
///
/// `rx` is always a receiver *local to this stream*: for [`Teardown::Direct`]
/// (`subscribe_event`) it is literally the actor's own per-topic broadcast
/// receiver; for [`Teardown::Supervised`] (`subscribe_event_stateless`) it is
/// a bridge channel a background task feeds, forwarding whichever actor
/// subscription currently backs it and re-subscribing underneath when that
/// one is lost — invisible to `next`/`drain`, which never care which case
/// they're in.
pub struct EventStream {
    id: SubscriptionId,
    device: Arc<RwLock<Arc<str>>>,
    attr_name: Arc<str>,
    rx: broadcast::Receiver<Arc<EventPayload>>,
    missed: u64,
    last_event_date: Option<SystemTime>,
    teardown: Teardown,
}

/// Shared between a stateless [`EventStream`]'s supervisor task
/// ([`run_stateless_supervisor`]) and the stream itself: the actor-level
/// subscription currently backing the stream, if it is connected right now.
/// `None` while the supervisor is retrying (initial connect, or between a
/// heartbeat-loss disconnect and its resubscribe) — nothing to unsubscribe
/// in that state.
type LiveSubscription = Arc<StdMutex<Option<(SubscriptionId, ConsumerHandle)>>>;

/// How an [`EventStream`] unsubscribes on drop (docs/18 C8 item 3 split this
/// in two): [`Teardown::Direct`] is the original `subscribe_event` shape —
/// one fixed actor subscription for the stream's whole lifetime, unsubscribed
/// directly. [`Teardown::Supervised`] is `subscribe_event_stateless` — a
/// background task owns the actor subscription's lifecycle (it may not exist
/// yet, or may have been torn down and rebuilt any number of times), so drop
/// unsubscribes whatever is currently live (if anything) and then stops the
/// task.
enum Teardown {
    Direct {
        consumer: ConsumerHandle,
    },
    Supervised {
        live: LiveSubscription,
        task: JoinHandle<()>,
    },
}

impl EventStream {
    /// This stream's subscription id — also on every [`Event`] it yields.
    pub fn id(&self) -> SubscriptionId {
        self.id
    }

    /// Stamp this stream's own id/device/attr_name onto a freshly decoded
    /// payload — shared by [`Self::next`] and [`Self::drain`] so the
    /// `Event` construction is written once. `device`/`attr_name` are
    /// `Arc<str>`, so this runs once per event without allocating: both
    /// clones are refcount bumps, not string copies.
    fn stamp(&self, payload: &EventPayload) -> Event {
        Event {
            id: self.id,
            device: self.device.read().unwrap().clone(),
            attr_name: self.attr_name.clone(),
            value: lift_payload(payload),
        }
    }

    /// Await the next event ("callback mode": a task looping on this).
    /// `None` only once the shared consumer actor itself has ended (process
    /// shutdown) — never on a merely-quiet attribute.
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            match self.rx.recv().await {
                Ok(payload) => {
                    self.last_event_date = Some(SystemTime::now());
                    return Some(self.stamp(&payload));
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    self.missed += n;
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// Drain every event currently buffered, non-blocking ("pull mode").
    pub fn drain(&mut self) -> Drained {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(payload) => {
                    self.last_event_date = Some(SystemTime::now());
                    events.push(self.stamp(&payload));
                }
                Err(broadcast::error::TryRecvError::Lagged(n)) => self.missed += n,
                Err(broadcast::error::TryRecvError::Empty)
                | Err(broadcast::error::TryRecvError::Closed) => break,
            }
        }
        Drained {
            events,
            missed: std::mem::take(&mut self.missed),
        }
    }

    /// A third mode alongside "callback" ([`Self::next`]) and "pull"
    /// ([`Self::drain`]): block for the first event, then keep collecting
    /// until either `max_rows` events are buffered or `max_age` has elapsed
    /// since that first one arrived — whichever comes first. The batch a
    /// bulk-write/ingest consumer actually wants: bounded latency *and*
    /// bounded size, instead of a caller reinventing this over `next`/`drain`
    /// with its own timer (`max_rows: 0` returns an empty batch immediately,
    /// without waiting). Blocks indefinitely if the stream is entirely idle —
    /// wrap the call in `tokio::time::timeout` for a caller that wants to
    /// give up on that too.
    pub async fn next_batch(&mut self, max_rows: usize, max_age: Duration) -> Drained {
        let mut events = Vec::new();
        if max_rows == 0 {
            return Drained { events, missed: 0 };
        }

        loop {
            match self.rx.recv().await {
                Ok(payload) => {
                    self.last_event_date = Some(SystemTime::now());
                    events.push(self.stamp(&payload));
                    break;
                }
                Err(broadcast::error::RecvError::Lagged(n)) => self.missed += n,
                Err(broadcast::error::RecvError::Closed) => {
                    return Drained {
                        events,
                        missed: std::mem::take(&mut self.missed),
                    };
                }
            }
        }

        let deadline = Instant::now() + max_age;
        while events.len() < max_rows {
            match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Ok(Ok(payload)) => {
                    self.last_event_date = Some(SystemTime::now());
                    events.push(self.stamp(&payload));
                }
                Ok(Err(broadcast::error::RecvError::Lagged(n))) => self.missed += n,
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
            }
        }

        Drained {
            events,
            missed: std::mem::take(&mut self.missed),
        }
    }

    /// Synchronous callback sugar over [`Self::drain`] — cppTango's
    /// `get_events(id, CallBack*)` pull-with-callback mode (docs/18 C8):
    /// invokes `f` once per buffered event, in the caller's own thread, no
    /// spawned task (unlike the threaded `CallBack::push_event` docs/18
    /// decision 4 already declined to port). Returns how many events were
    /// dropped by the ring's overflow policy since the last drain.
    pub fn for_each_drained(&mut self, f: impl FnMut(Event)) -> u64 {
        run_each(self.drain(), f)
    }

    /// Events currently buffered, without draining them.
    pub fn len(&self) -> usize {
        self.rx.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rx.is_empty()
    }

    /// Wall-clock arrival time of the last event this stream yielded (via
    /// either `next` or `drain`) — not the device's own `TimeVal`, which
    /// only some event kinds (`AttrValue*`) carry at all.
    pub fn last_event_date(&self) -> Option<SystemTime> {
        self.last_event_date
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        match &self.teardown {
            Teardown::Direct { consumer } => consumer.unsubscribe(self.id),
            Teardown::Supervised { live, task } => {
                if let Some((id, consumer)) = live.lock().unwrap().take() {
                    consumer.unsubscribe(id);
                }
                task.abort();
            }
        }
    }
}

impl DeviceProxy {
    /// Subscribe to one attribute's events: resolves this device's admin
    /// device, calls `ZmqEventSubscriptionChange` to get the ZMQ rendezvous
    /// (docs/04), then hands it to the process-wide consumer actor
    /// (`connect`s its sockets to this server if not already, sets the
    /// topic's `SUBSCRIBE` filter if this is the first subscriber) and
    /// returns the resulting [`EventStream`].
    ///
    /// `capacity` is the broadcast ring size for *this* stream — cppTango's
    /// `event_queue_size` (docs/18 §5); the first subscriber to a given
    /// topic picks it (later subscribers to the same topic share that
    /// buffer's capacity, same as a real ZMQ SUB fan-out sharing one
    /// upstream channel would).
    pub async fn subscribe_event(
        &self,
        attribute: &str,
        event_type: EventType,
        capacity: usize,
    ) -> Result<EventStream, EventError> {
        let (name, rendezvous) = self.rendezvous(attribute, event_type).await?;

        let consumer = registry::consumer_handle().await;
        let (id, rx) = consumer
            .subscribe(
                &rendezvous.event_endpoint,
                &rendezvous.heartbeat_endpoint,
                &rendezvous.heartbeat_topic,
                &rendezvous.event_topic,
                event_type,
                self.idl_version(),
                capacity,
            )
            .await?;

        Ok(EventStream {
            id,
            device: Arc::new(RwLock::new(Arc::from(name))),
            attr_name: Arc::from(attribute),
            rx,
            missed: 0,
            last_event_date: None,
            teardown: Teardown::Direct { consumer },
        })
    }

    /// Like [`Self::subscribe_event`], but never fails: cppTango's
    /// `subscribe_event(..., stateless: true)` (docs/18 C8 item 3, deferred
    /// until now). Returns an [`EventStream`] immediately, even if the
    /// device/admin/attribute isn't reachable yet — a background task
    /// ([`run_stateless_supervisor`]) retries the whole rendezvous-then-
    /// actor-subscribe sequence every [`RESUBSCRIBE_RETRY_INTERVAL`] until it
    /// succeeds, and re-runs the same sequence whenever a live subscription
    /// later reports heartbeat loss — one retry loop serving both cases
    /// (docs/18 axis 3 §2's "not yet built" resubscribe note and this
    /// item share the same machinery rather than two). Every gap between a
    /// connect attempt and its success — including the very first one —
    /// delivers one synthetic `Errors` event (reason
    /// [`HEARTBEAT_TIMEOUT_REASON`], the same one a real heartbeat loss
    /// uses) so a draining caller can tell "not currently receiving events"
    /// from "no events yet".
    ///
    /// Unlike `subscribe_event`, this stream's [`EventStream::id`] is not the
    /// actor's own subscription id (that one is torn down and rebuilt across
    /// retries) — it is minted once, up front, via
    /// [`tango_zmq_events::consumer::detached_subscription_id`], so it stays
    /// stable for the stream's whole lifetime regardless of how many times
    /// the underlying wire subscription is rebuilt.
    pub async fn subscribe_event_stateless(
        &self,
        attribute: &str,
        event_type: EventType,
        capacity: usize,
    ) -> EventStream {
        let id = tango_zmq_events::consumer::detached_subscription_id();
        let device = Arc::new(RwLock::new(Arc::from(
            self.name.clone().unwrap_or_default(),
        )));
        let (tx, rx) = broadcast::channel(capacity.max(1));
        let live: LiveSubscription = Arc::new(StdMutex::new(None));

        let task = tokio::spawn(run_stateless_supervisor(
            self.clone(),
            attribute.to_string(),
            event_type,
            capacity,
            Arc::clone(&device),
            tx,
            Arc::clone(&live),
        ));

        EventStream {
            id,
            device,
            attr_name: Arc::from(attribute),
            rx,
            missed: 0,
            last_event_date: None,
            teardown: Teardown::Supervised { live, task },
        }
    }

    /// Like [`Self::subscribe_event`], but instead of returning a dedicated
    /// [`EventStream`], feeds every decode of this subscription into the
    /// sink behind `sink` — a channel already shared by other subscriptions
    /// (docs/18 §5's large-array case: N attributes drained by one scan loop
    /// instead of N). Returns the [`SubscriptionId`] this subscription's
    /// events will carry in the sink. The sink unsubscribes every
    /// subscription it was ever given on its own `Drop`, the same way
    /// `EventStream` unsubscribes itself — just fanned out over every id it
    /// collected instead of one.
    ///
    /// Takes a [`SinkHandle`] (see [`EventSink::handle`]) rather than the
    /// sink itself so a subscription manager can add/remove subscriptions
    /// concurrently — including *while* another task holds the sink `&mut`
    /// in a drain loop, the exact shape a bulk ingestor's startup and
    /// resubscribe paths need.
    pub async fn subscribe_event_into(
        &self,
        attribute: &str,
        event_type: EventType,
        sink: &SinkHandle,
    ) -> Result<SubscriptionId, EventError> {
        let (name, rendezvous) = self.rendezvous(attribute, event_type).await?;

        let consumer = registry::consumer_handle().await;
        let id = consumer
            .subscribe_into(
                &rendezvous.event_endpoint,
                &rendezvous.heartbeat_endpoint,
                &rendezvous.heartbeat_topic,
                &rendezvous.event_topic,
                event_type,
                self.idl_version(),
                Arc::from(name.as_str()),
                Arc::from(attribute),
                sink.tx.clone(),
                Arc::clone(&sink.shared.missed),
            )
            .await?;
        let _ = sink.shared.consumer.set(consumer);
        sink.shared.ids.lock().unwrap().push(id);
        Ok(id)
    }

    /// Re-run the `ZmqEventSubscriptionChange` "subscribe" handshake for an
    /// attribute this client is already subscribed to, without touching the
    /// local subscription at all — the client half of cppTango's
    /// `KeepAliveThread` keep-alive (docs/18 axis 3 §3's "not yet built"
    /// note): a Tango server expires event subscriptions that are never
    /// re-confirmed, so any long-lived subscription must re-issue this call
    /// periodically (cppTango's own period is well under the server's
    /// timeout; every ~3 minutes is safe) or the server silently stops
    /// publishing while the local ZMQ filter sits waiting forever.
    ///
    /// Returns the rendezvous the server answered with, so a caller can
    /// compare it against the previous answer: a changed event endpoint
    /// means the server restarted since the subscription was made — the
    /// existing actor subscription points at a dead publisher and should be
    /// rebuilt (unsubscribe + `subscribe_event_into` again), even if no
    /// heartbeat-loss event was ever observed (e.g. it was dropped by a
    /// full sink during an overload).
    pub async fn confirm_event_subscription(
        &self,
        attribute: &str,
        event_type: EventType,
    ) -> Result<EventRendezvous, EventError> {
        let (_name, rendezvous) = self.rendezvous(attribute, event_type).await?;
        Ok(rendezvous)
    }

    /// Shared by [`Self::subscribe_event`]/[`Self::subscribe_event_into`]/
    /// [`Self::confirm_event_subscription`]/[`run_stateless_supervisor`]:
    /// resolve this device's admin device and run the
    /// `ZmqEventSubscriptionChange` rendezvous handshake (docs/04).
    /// Returns this device's own name alongside the rendezvous since every
    /// caller stamps it onto every event it delivers.
    async fn rendezvous(
        &self,
        attribute: &str,
        event_type: EventType,
    ) -> Result<(String, EventRendezvous), EventError> {
        let name = self.cached_name().await.map_err(EventError::Invoke)?;
        let admin = self.admin().await.map_err(EventError::Admin)?;

        let argin = TangoAny::DevVarStringArray(vec![
            name.to_lowercase(),
            attribute.to_lowercase(),
            "subscribe".to_string(),
            event_type.suffix().to_string(),
            "5".to_string(),
        ]);
        let reply = admin
            .command_inout("ZmqEventSubscriptionChange", argin)
            .await
            .map_err(EventError::Invoke)?;
        Ok((name, parse_rendezvous(reply)?))
    }
}

/// How long [`run_stateless_supervisor`] waits between a failed connect
/// attempt (device/admin/attribute not reachable yet) or a heartbeat-loss
/// resubscribe and its next try. Same order of magnitude as
/// [`tango_zmq_events::consumer::DEFAULT_HEARTBEAT_TIMEOUT`] — no reason to
/// hammer a device that is down faster than it would even notice its own
/// heartbeat had gone missing.
const RESUBSCRIBE_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// The background task behind [`DeviceProxy::subscribe_event_stateless`]:
/// alternates between "not currently subscribed" (initial connect, or after
/// a resubscribe-triggering heartbeat loss) and "forwarding one live actor
/// subscription's events into `tx`" for as long as the [`EventStream`] this
/// feeds is alive — ended by that stream's `Drop` aborting this task.
///
/// A connect attempt is the same `rendezvous` + `ConsumerHandle::subscribe`
/// sequence `subscribe_event` runs once; here it runs in a loop, and a
/// failure (either step) just means try again after
/// [`RESUBSCRIBE_RETRY_INTERVAL`] rather than propagating an error — there is
/// no caller left to propagate one to, `subscribe_event_stateless` already
/// returned. Once connected, every decode is forwarded to `tx` unchanged
/// *except* that a synthetic heartbeat-loss `Errors` event (detected by
/// [`HEARTBEAT_TIMEOUT_REASON`], the same one the actor already emits for a
/// quiet heartbeat channel) also ends the forwarding loop and drops back to
/// retrying — that reused signal is the whole resubscribe trigger, per
/// docs/18 axis 3 §2's "not yet built" note and this item sharing one
/// mechanism rather than two.
async fn run_stateless_supervisor(
    proxy: DeviceProxy,
    attribute: String,
    event_type: EventType,
    capacity: usize,
    device: Arc<RwLock<Arc<str>>>,
    tx: broadcast::Sender<Arc<EventPayload>>,
    live: LiveSubscription,
) {
    loop {
        let Ok((name, rendezvous)) = proxy.rendezvous(&attribute, event_type).await else {
            let _ = tx.send(Arc::new(stateless_pending_payload()));
            tokio::time::sleep(RESUBSCRIBE_RETRY_INTERVAL).await;
            continue;
        };

        let consumer = registry::consumer_handle().await;
        let subscribed = consumer
            .subscribe(
                &rendezvous.event_endpoint,
                &rendezvous.heartbeat_endpoint,
                &rendezvous.heartbeat_topic,
                &rendezvous.event_topic,
                event_type,
                proxy.idl_version(),
                capacity,
            )
            .await;
        let Ok((sub_id, mut rx)) = subscribed else {
            let _ = tx.send(Arc::new(stateless_pending_payload()));
            tokio::time::sleep(RESUBSCRIBE_RETRY_INTERVAL).await;
            continue;
        };

        *device.write().unwrap() = Arc::from(name);
        *live.lock().unwrap() = Some((sub_id, consumer));

        loop {
            match rx.recv().await {
                Ok(payload) => {
                    let lost = is_heartbeat_loss(&payload);
                    let _ = tx.send(payload);
                    if lost {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }

        if let Some((old_id, old_consumer)) = live.lock().unwrap().take() {
            old_consumer.unsubscribe(old_id);
        }
        tokio::time::sleep(RESUBSCRIBE_RETRY_INTERVAL).await;
    }
}

/// Whether a decoded payload is the actor's own synthetic heartbeat-loss
/// signal, shared by [`run_stateless_supervisor`] to detect "resubscribe
/// now" rather than duplicating the reason string it matches on.
fn is_heartbeat_loss(payload: &EventPayload) -> bool {
    matches!(payload, EventPayload::Errors(errs)
        if errs.iter().any(|e| e.reason == HEARTBEAT_TIMEOUT_REASON))
}

/// What [`run_stateless_supervisor`] delivers in place of real events while
/// not currently subscribed — deliberately the same reason a real heartbeat
/// loss reports ([`HEARTBEAT_TIMEOUT_REASON`]): to a draining caller both
/// mean exactly the same thing, "not currently receiving events for this
/// subscription."
fn stateless_pending_payload() -> EventPayload {
    EventPayload::Errors(vec![DevError {
        reason: HEARTBEAT_TIMEOUT_REASON.to_string(),
        desc: "stateless subscription not currently connected; retrying in the background"
            .to_string(),
        origin: "tango-client::events::subscribe_event_stateless".to_string(),
        severity: ErrSeverity::ERR,
    }])
}

/// The ZMQ rendezvous a device's `ZmqEventSubscriptionChange` answered with
/// — where its events and heartbeats publish, and the two SUB filters that
/// select them. Public (and comparable) so a keep-alive caller
/// ([`DeviceProxy::confirm_event_subscription`]) can detect a server restart
/// by the answer changing between confirmations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRendezvous {
    pub heartbeat_endpoint: String,
    pub event_endpoint: String,
    pub event_topic: String,
    pub heartbeat_topic: String,
}

/// Parse `ZmqEventSubscriptionChange`'s `DevVarLongStringArray` reply
/// (`svalue = [heartbeat_endpoint, event_endpoint, <alternate pairs...>,
/// event_topic, channel_name]`, docs/04) — the Rust counterpart of
/// `tango_ex`'s `Tango.EventSubscription.from_reply/2`. Only the fields this
/// client currently acts on are kept; alternate endpoint pairs are parsed
/// (to locate the real topic/endpoint) and then dropped.
///
/// `channel_name` (the last element) is the admin device's *channel*, not
/// the literal heartbeat topic: cppTango's `ZmqEventSupplier` publishes every
/// heartbeat under `channel_name + "." + HEARTBEAT_EVENT_NAME` (`tango_const.h`'s
/// `HEARTBEAT_EVENT_NAME = "heartbeat"`) — confirmed live against a real
/// TangoTest server (`.../dserver/tangotest/test.heartbeat` on the wire vs.
/// `.../dserver/tangotest/test` from this reply alone). Using the bare
/// channel name as `heartbeat_topic` still *received* every heartbeat
/// (ZMQ SUB filtering is a byte-prefix match, and the bare channel name is a
/// prefix of the real topic), which is why subscribing ever worked at all —
/// but every exact-string lookup this client does against `heartbeat_topic`
/// (tracking "have we seen a heartbeat for this topic recently") silently
/// never matched, so the very first heartbeat this client received after
/// each connect (whichever one happened to be in flight before the topic
/// state's initial timestamp was set) was also the *last* one ever recorded
/// — guaranteeing a synthetic heartbeat-loss timeout at just about exactly
/// [`tango_zmq_events::consumer::DEFAULT_HEARTBEAT_TIMEOUT`] after every
/// subscribe, regardless of real server health. Appending the suffix here,
/// once, at the source, fixes every consumer of `heartbeat_topic` (the ZMQ
/// SUB filter and the exact-match tracking both need the same string; a
/// filter on the fuller, correct topic is if anything more precise than the
/// old bare-channel-name prefix).
fn parse_rendezvous(reply: TangoAny) -> Result<EventRendezvous, EventError> {
    let arr = match reply {
        TangoAny::DevVarLongStringArray(v) => v,
        other => return Err(EventError::UnexpectedReply(other)),
    };
    match arr.svalue.as_slice() {
        [heartbeat, event, rest @ ..] if rest.len() >= 2 => Ok(EventRendezvous {
            heartbeat_endpoint: heartbeat.clone(),
            event_endpoint: event.clone(),
            event_topic: rest[rest.len() - 2].clone(),
            heartbeat_topic: format!("{}.heartbeat", rest[rest.len() - 1]),
        }),
        other => Err(EventError::MalformedRendezvous(other.to_vec())),
    }
}

/// A single shared queue many subscriptions feed (docs/18 §5's large-array
/// case): one scan loop drains once instead of once per subscribed
/// attribute. Internally a bounded `mpsc` — multi-producer (the shared
/// consumer actor forwards every subscription's decode into the same
/// channel via `try_send`) / single-consumer (this sink), no mutex in the
/// hot path. `missed` is a shared counter rather than a local field because
/// the actor itself increments it, on the other side of the channel, when
/// `try_send` finds the sink full.
///
/// Every subscription added via [`DeviceProxy::subscribe_event_into`] is
/// unsubscribed automatically when this sink drops (`Drop`, below) — the
/// same guarantee `EventStream` gives for its one subscription, generalized
/// over however many this sink has collected. This type is the *drain* half;
/// subscriptions are added through the clonable [`SinkHandle`]
/// ([`Self::handle`]), so a subscription manager can keep subscribing,
/// unsubscribing, and rebuilding while a pump task holds this half `&mut`
/// in its drain loop.
pub struct EventSink {
    rx: mpsc::Receiver<tango_zmq_events::consumer::SinkEvent>,
    handle: SinkHandle,
}

/// The subscribe half of an [`EventSink`], cheap to clone and free of the
/// receiver: everything [`DeviceProxy::subscribe_event_into`] needs to add a
/// subscription (the shared `tx`, the shared `missed` counter) plus the
/// bookkeeping `EventSink`'s `Drop` uses to unsubscribe them all. Holding a
/// `SinkHandle` does not keep the subscriptions alive — dropping the
/// `EventSink` itself unsubscribes everything regardless of outstanding
/// handles (nobody is draining anymore, so delivery would only fill the
/// channel and count misses).
#[derive(Clone)]
pub struct SinkHandle {
    tx: mpsc::Sender<tango_zmq_events::consumer::SinkEvent>,
    shared: Arc<SinkShared>,
}

/// State shared between an [`EventSink`] and every [`SinkHandle`] cloned
/// from it.
struct SinkShared {
    /// Incremented by the consumer actor when `try_send` finds the sink
    /// full — its own `Arc` (not a plain field) because the actor holds a
    /// clone on the other side of the channel.
    missed: Arc<AtomicU64>,
    /// The process-wide consumer actor (docs/18 decision 6 — there is only
    /// ever one; `registry::consumer_handle()` is a cached singleton, so
    /// every subscription this sink collects resolves to a clone of the
    /// *same* handle, and `OnceLock::set` losing a race just drops a
    /// redundant clone) plus every id it handed out, so unsubscribe — one
    /// id or all of them on `Drop` — goes through one shared handle.
    consumer: std::sync::OnceLock<ConsumerHandle>,
    ids: StdMutex<Vec<SubscriptionId>>,
}

impl SinkHandle {
    /// Drop one subscription from the sink without touching the others —
    /// the resubscribe half of a supervised ingest (a heartbeat-lost
    /// subscription must be unsubscribed before `subscribe_event_into` is
    /// called again for the same attribute, or the topic ends up with two
    /// sink targets and every event delivered twice).
    pub fn unsubscribe(&self, id: SubscriptionId) {
        self.shared.ids.lock().unwrap().retain(|i| *i != id);
        if let Some(consumer) = self.shared.consumer.get() {
            consumer.unsubscribe(id);
        }
    }
}

impl EventSink {
    /// `capacity` bounds the shared channel every subscription feeds —
    /// cppTango has no equivalent (its merged queue is unbounded, guarded
    /// only by an `omni_mutex`); a bounded channel here is what makes
    /// `try_send` on the actor side non-blocking (§5).
    pub fn with_capacity(capacity: usize) -> Self {
        let (tx, rx) = mpsc::channel(capacity);
        Self {
            rx,
            handle: SinkHandle {
                tx,
                shared: Arc::new(SinkShared {
                    missed: Arc::new(AtomicU64::new(0)),
                    consumer: std::sync::OnceLock::new(),
                    ids: StdMutex::new(Vec::new()),
                }),
            },
        }
    }

    /// The subscribe half — pass to [`DeviceProxy::subscribe_event_into`],
    /// clone freely across tasks.
    pub fn handle(&self) -> SinkHandle {
        self.handle.clone()
    }

    /// See [`SinkHandle::unsubscribe`].
    pub fn unsubscribe(&self, id: SubscriptionId) {
        self.handle.unsubscribe(id);
    }

    /// Events dropped by the overflow policy (a full sink at actor
    /// `try_send` time) since the last [`Self::drain`]/[`Self::next_batch`]
    /// call — for a consumer built on [`Self::next`], which never touches
    /// the counter itself. Resets the counter.
    pub fn take_missed(&self) -> u64 {
        self.handle.shared.missed.swap(0, Ordering::Relaxed)
    }

    /// Await the next event from any subscription feeding this sink
    /// ("callback mode", mirroring [`EventStream::next`]) — an inherent
    /// method rather than relying on the [`Stream`] impl below plus a
    /// `StreamExt`-providing crate a caller would otherwise have to add
    /// just to get this one-liner.
    pub async fn next(&mut self) -> Option<Event> {
        self.rx.recv().await.map(event_from_sink)
    }

    /// Drain every event currently buffered across every subscription
    /// feeding this sink, non-blocking.
    pub fn drain(&mut self) -> Drained {
        let mut events = Vec::new();
        while let Ok(raw) = self.rx.try_recv() {
            events.push(event_from_sink(raw));
        }
        Drained {
            events,
            missed: self.take_missed(),
        }
    }

    /// The merged-sink counterpart of [`EventStream::next_batch`]: block for
    /// the first event from *any* subscription feeding this sink, then keep
    /// collecting — across however many devices/attributes were merged in —
    /// until `max_rows` is reached or `max_age` has elapsed since that first
    /// arrival. This is the shape a bounded, bulk-write ingest consumer
    /// wants: one shared queue across everything it collects, handed back in
    /// caller-sized, caller-paced batches instead of a fixed poll tick.
    pub async fn next_batch(&mut self, max_rows: usize, max_age: Duration) -> Drained {
        let mut events = Vec::new();
        if max_rows == 0 {
            return Drained { events, missed: 0 };
        }

        let Some(first) = self.rx.recv().await else {
            return Drained {
                events,
                missed: self.take_missed(),
            };
        };
        events.push(event_from_sink(first));

        let deadline = Instant::now() + max_age;
        while events.len() < max_rows {
            match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Ok(Some(raw)) => events.push(event_from_sink(raw)),
                Ok(None) | Err(_) => break,
            }
        }

        Drained {
            events,
            missed: self.take_missed(),
        }
    }

    /// Synchronous callback sugar over [`Self::drain`] (docs/18 C8),
    /// mirroring [`EventStream::for_each_drained`] for the merged-sink case.
    pub fn for_each_drained(&mut self, f: impl FnMut(Event)) -> u64 {
        run_each(self.drain(), f)
    }

    /// Events currently buffered, without draining them.
    pub fn len(&self) -> usize {
        self.rx.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rx.is_empty()
    }
}

impl Drop for EventSink {
    fn drop(&mut self) {
        let shared = &self.handle.shared;
        if let Some(consumer) = shared.consumer.get() {
            for id in shared.ids.lock().unwrap().drain(..) {
                consumer.unsubscribe(id);
            }
        }
    }
}

/// Shared by [`EventSink::drain`]/[`EventSink::next`]/[`Stream::poll_next`]
/// so the `SinkEvent` → `Event` conversion is written once. `raw.device`/
/// `raw.attr_name` are already `Arc<str>` (set once by `tango-client` at
/// subscribe time — see `tango-zmq-events::consumer`'s module doc), so this
/// is a refcount bump per field, not an allocation, on the merged-sink path
/// every event in `tango-pump`'s ingest pipeline takes.
fn event_from_sink(raw: tango_zmq_events::consumer::SinkEvent) -> Event {
    Event {
        id: raw.id,
        device: raw.device,
        attr_name: raw.attr_name,
        value: lift_payload(&raw.payload),
    }
}

/// A further way to consume this sink, alongside `next()`/`drain()`/
/// `for_each_drained()`: `tokio::sync::mpsc::Receiver` exposes a public
/// `poll_recv`, so this composes for free with `select!`/`StreamExt::merge`
/// and similar combinators — unlike `EventStream` (backed by
/// `broadcast::Receiver`, which has no public poll-based access and would
/// need a consuming adapter plus an extra `tokio-stream` dependency to get
/// the same treatment). `next()` above already covers the common
/// `.await`-in-a-loop case with no extra crate needed; this impl is for
/// callers who do already depend on a `StreamExt`-providing crate and want
/// to compose this sink with other streams.
impl Stream for EventSink {
    type Item = Event;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut()
            .rx
            .poll_recv(cx)
            .map(|raw| raw.map(event_from_sink))
    }
}
