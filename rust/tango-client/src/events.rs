//! docs/18 axis 2 "events.rs": the `subscribe_event` API, the admin
//! `ZmqEventSubscriptionChange` rendezvous, and [`EventStream`] — the
//! queue-drain model (docs/18 §5) over the single process-wide consumer
//! actor ([`crate::registry::consumer_handle`], docs/18 decision 6). This
//! file is the only place in `tango-client` that knows about
//! `tango-zmq-events`; ops files never subscribe to anything themselves.

use std::sync::Arc;
use std::time::SystemTime;

use tokio::sync::broadcast;

use tango_types::canonical::{self, Attribute, AttributeConfig};
use tango_types::generated::{
    AttDataReady, AttributeValue, AttributeValue_3, DevFailed, DevIntrChange, DevPipeData, TangoAny,
};
use tango_zmq_events::consumer::ConsumerError;
pub use tango_zmq_events::consumer::SubscriptionId;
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
/// still each report their own id).
#[derive(Debug, Clone)]
pub struct Event {
    pub id: SubscriptionId,
    pub value: EventValue,
}

/// The result of a non-blocking [`EventStream::drain`] (docs/18 §5's "pull
/// mode"): every event the stream had buffered, plus how many were dropped
/// by the broadcast ring's drop-oldest overflow policy since the last call.
#[derive(Debug, Clone)]
pub struct Drained {
    pub events: Vec<Event>,
    pub missed: u64,
}

/// One subscription's event stream — cppTango's push (`CallBack`) and pull
/// (`event_queue_size`/`get_events`) modes collapsed into a single type
/// (docs/18 §5): `next().await` is push mode, `drain()` is pull mode.
/// Dropping this stream unsubscribes (last subscriber of a topic clears the
/// ZMQ filter — [`tango_zmq_events::consumer::ConsumerHandle::unsubscribe`]).
pub struct EventStream {
    id: SubscriptionId,
    rx: broadcast::Receiver<Arc<EventPayload>>,
    consumer: tango_zmq_events::consumer::ConsumerHandle,
    missed: u64,
    last_event_date: Option<SystemTime>,
}

impl EventStream {
    /// This stream's subscription id — also on every [`Event`] it yields.
    pub fn id(&self) -> SubscriptionId {
        self.id
    }

    /// Await the next event ("callback mode": a task looping on this).
    /// `None` only once the shared consumer actor itself has ended (process
    /// shutdown) — never on a merely-quiet attribute.
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            match self.rx.recv().await {
                Ok(payload) => {
                    self.last_event_date = Some(SystemTime::now());
                    return Some(Event {
                        id: self.id,
                        value: lift_payload(&payload),
                    });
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
                    events.push(Event {
                        id: self.id,
                        value: lift_payload(&payload),
                    });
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
        self.consumer.unsubscribe(self.id);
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
        let rendezvous = parse_rendezvous(reply)?;

        let consumer = registry::consumer_handle().await;
        let (id, rx) = consumer
            .subscribe(
                &rendezvous.event_endpoint,
                &rendezvous.heartbeat_endpoint,
                &rendezvous.event_topic,
                event_type,
                self.idl_version(),
                capacity,
            )
            .await?;

        Ok(EventStream {
            id,
            rx,
            consumer,
            missed: 0,
            last_event_date: None,
        })
    }
}

struct Rendezvous {
    heartbeat_endpoint: String,
    event_endpoint: String,
    event_topic: String,
}

/// Parse `ZmqEventSubscriptionChange`'s `DevVarLongStringArray` reply
/// (`svalue = [heartbeat_endpoint, event_endpoint, <alternate pairs...>,
/// event_topic, channel_name]`, docs/04) — the Rust counterpart of
/// `tango_ex`'s `Tango.EventSubscription.from_reply/2`. Only the fields this
/// client currently acts on are kept; alternate endpoint pairs and the
/// channel name are parsed (to locate the real topic/endpoint) and then
/// dropped.
fn parse_rendezvous(reply: TangoAny) -> Result<Rendezvous, EventError> {
    let arr = match reply {
        TangoAny::DevVarLongStringArray(v) => v,
        other => return Err(EventError::UnexpectedReply(other)),
    };
    match arr.svalue.as_slice() {
        [heartbeat, event, rest @ ..] if rest.len() >= 2 => Ok(Rendezvous {
            heartbeat_endpoint: heartbeat.clone(),
            event_endpoint: event.clone(),
            event_topic: rest[rest.len() - 2].clone(),
        }),
        other => Err(EventError::MalformedRendezvous(other.to_vec())),
    }
}
