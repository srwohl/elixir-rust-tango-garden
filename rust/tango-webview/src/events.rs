//! Event plumbing, rebased onto `tango-pump` (docs/19): this app no longer
//! owns any subscription lifecycle of its own — every Sub button and every
//! device-wide "sink" panel is a `pump.add(AttrSpec)`, every Unsub a
//! `pump.remove(id)`, and the pump's manager supplies what the old
//! hand-rolled `EventHub` never had: retry-forever on unreachable
//! attributes, heartbeat-loss rebuilds, and the keep-alive re-confirmation
//! a Tango server requires of any subscription held longer than ~10
//! minutes (exactly the bug a long-lived browser tab would have hit).
//!
//! Two bridge tasks feed the WebSocket bus: one forwards the pump's
//! `live_feed` (every event, decoded once, shared as `Arc<Event>`), coalesced
//! over [`UiBatchConfig::max_age`] into one `event_batch` frame rather than
//! one message per event; one publishes a `pump_metrics` snapshot every
//! couple of seconds so the ingest pipeline's own health (batches, rows,
//! ingest drops, live/pending subscriptions) is visible in the browser —
//! the webview twin of `PullIngestor`'s terminal dashboard.
//!
//! Frames are **binary** (see [`assemble`]): a small JSON envelope followed by
//! a binary region holding every large attribute array as raw little-endian
//! bytes. That keeps the server off the hot path it used to be on — a
//! million-element image no longer becomes a `serde_json::Value` tree of
//! `Number` nodes and then decimal text; it's a slice appended to the frame
//! (a memcpy), and the browser views those bytes as a typed array. Building
//! the frame once and broadcasting `Bytes` makes each connected tab a
//! refcount bump, not a re-serialization.
//!
//! The event bridge batches the *transport*, not the data: every event is
//! still delivered (unlike `tango-pump`'s `conflated_feed`, which keeps only
//! the latest value per attribute per pump batch) — this feed doubles as a
//! live event *log* in the browser, so dropping intermediate events would be a
//! visible behavior change, not just a perf one. Coalescing instead just cuts
//! how many broadcast sends / WebSocket frames / browser `onmessage` calls one
//! burst of events costs, independent of how the browser renders them.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex};
use tokio::time::Instant;

use tango_client::{Event, EventType, EventValue};
use tango_pump::{AttrSpec, EntryId, Pump, PumpSnapshot};
use tango_types::canonical::Attribute;

use crate::tango_json::{attribute_config_to_json, attribute_to_json, attribute_to_json_bin};

/// How often the `pump_metrics` SSE message is published.
const METRICS_INTERVAL: Duration = Duration::from_secs(2);

/// The live-event bridge's coalescing window — the "page refresh rate"
/// knob: many events arriving within `max_age` of the first one in a batch
/// go out as one `event_batch` frame instead of one frame each. `max_rows`
/// bounds one frame's event count the same way `tango-pump`'s own batching
/// does, so a burst across many attributes can't grow one frame's envelope
/// unboundedly. `max_age: Duration::ZERO` forwards every event immediately
/// (one-row batches) — the pre-batching behavior, for anyone who wants the
/// lowest possible latency over the lowest possible transport cost.
pub struct UiBatchConfig {
    pub max_rows: usize,
    pub max_age: Duration,
}

pub struct EventHub {
    tx: broadcast::Sender<Bytes>,
    pump: Arc<Pump>,
    /// The entry ids each device-wide "sink" panel added, so `stop_sink`
    /// can remove exactly its own group (individual Sub-button
    /// subscriptions are tracked by the pump itself, not here).
    sink_groups: Mutex<HashMap<String, Vec<EntryId>>>,
}

impl EventHub {
    pub fn new(pump: Arc<Pump>, ui_batch: UiBatchConfig) -> Self {
        let (tx, _rx) = broadcast::channel(4096);
        let max_rows = ui_batch.max_rows.max(1);

        let mut feed = pump
            .live_feed()
            .expect("AppState builds the pump with live_tap");
        let event_tx = tx.clone();
        tokio::spawn(async move {
            loop {
                let first = match feed.recv().await {
                    Ok(ev) => ev,
                    // Lagged just means no SSE client kept up — the feed
                    // itself is fine, keep forwarding from wherever it is.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                // A "sink" panel's subscriptions live in the pump, not in
                // any particular browser tab — closing every WebSocket
                // doesn't stop the pump's events, so without this check this
                // task would keep coalescing and building `event_batch_frame`
                // for every event flowing through the pipeline with nowhere
                // to send it. `receiver_count` is exactly "how many `/api/ws`
                // connections are open right now" (each handler holds a
                // `broadcast::Receiver`, dropped when the client disconnects),
                // so skip straight past this whole window when it's zero
                // rather than coalescing a batch just to fail a `send`.
                if event_tx.receiver_count() == 0 {
                    continue;
                }

                let mut batch = vec![first];
                if !ui_batch.max_age.is_zero() {
                    let deadline = Instant::now() + ui_batch.max_age;
                    while batch.len() < max_rows {
                        tokio::select! {
                            _ = tokio::time::sleep_until(deadline) => break,
                            ev = feed.recv() => match ev {
                                Ok(ev) => batch.push(ev),
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => break,
                            },
                        }
                    }
                }
                let _ = event_tx.send(event_batch_frame(&batch));
            }
        });

        let metrics_pump = Arc::clone(&pump);
        let metrics_tx = tx.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(METRICS_INTERVAL);
            loop {
                tick.tick().await;
                if metrics_tx.receiver_count() > 0 {
                    let _ = metrics_tx.send(control_frame(metrics_json(&metrics_pump.metrics())));
                }
            }
        });

        EventHub {
            tx,
            pump,
            sink_groups: Mutex::new(HashMap::new()),
        }
    }

    pub fn feed(&self) -> broadcast::Receiver<Bytes> {
        self.tx.subscribe()
    }

    /// Subscribe one attribute through the pump. Unlike the pre-pump
    /// version this cannot fail on an unreachable attribute — the manager
    /// accepts it and retries forever; `list_streams`'s `live` flag is
    /// where "not connected yet" shows.
    pub async fn start_stream(
        &self,
        device: String,
        attr: String,
        event_type: EventType,
    ) -> Result<EntryId, String> {
        let id = self
            .pump
            .add(AttrSpec {
                device: device.clone(),
                attr: attr.clone(),
                event_type,
            })
            .await
            .map_err(|e| e.to_string())?;
        let _ = self.tx.send(control_frame(json!({
            "kind": "subscribed", "sub_id": id, "device": device,
            "attr": attr, "event_type": format!("{event_type:?}"),
        })));
        Ok(id)
    }

    pub async fn stop_stream(&self, id: EntryId) -> bool {
        // Also forget it from any sink group that contained it, so a later
        // stop_sink doesn't re-remove an id the user already stopped.
        for ids in self.sink_groups.lock().await.values_mut() {
            ids.retain(|i| *i != id);
        }
        self.pump.remove(id).await.unwrap_or(false)
    }

    /// Every pump subscription for `device` — `(sub_id, attr, event_type,
    /// live)` — the source of truth the browser re-syncs its Sub/Unsub
    /// button state from.
    pub async fn list_streams(&self, device: &str) -> Vec<(EntryId, String, String, bool)> {
        self.pump
            .subscriptions()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.device.eq_ignore_ascii_case(device))
            .map(|s| (s.id, s.attr, format!("{:?}", s.event_type), s.live))
            .collect()
    }

    /// The device-wide panel: add every attribute in `attrs` to the pump as
    /// one named group. With the pump underneath, per-attribute failure is
    /// no longer a subscribe-time error — everything is accepted and
    /// retried, so the reply reports all of them as added.
    pub async fn start_sink(
        &self,
        device_name: String,
        attrs: Vec<String>,
        event_type: EventType,
    ) -> Result<Value, String> {
        {
            let groups = self.sink_groups.lock().await;
            if groups.contains_key(&device_name) {
                return Err(format!("{device_name} already has a running sink group"));
            }
        }

        let mut ids = Vec::with_capacity(attrs.len());
        for attr in &attrs {
            let id = self
                .pump
                .add(AttrSpec {
                    device: device_name.clone(),
                    attr: attr.clone(),
                    event_type,
                })
                .await
                .map_err(|e| e.to_string())?;
            ids.push(id);
        }
        self.sink_groups.lock().await.insert(device_name, ids);
        Ok(json!({"subscribed": attrs, "failed": []}))
    }

    pub async fn stop_sink(&self, device_name: &str) -> bool {
        let Some(ids) = self.sink_groups.lock().await.remove(device_name) else {
            return false;
        };
        for id in ids {
            let _ = self.pump.remove(id).await;
        }
        true
    }
}

/// WebSocket frame layout (one binary message):
///
/// ```text
/// [ u32 LE json_len ][ json_len bytes UTF-8 JSON ][ binary region ]
/// ```
///
/// The JSON is the message envelope — a control message (`subscribed`,
/// `pump_metrics`) or an `event_batch`. Large attribute arrays are *not* in
/// the JSON: each is a `{"__bin__": {dtype, off, len}}` descriptor whose raw
/// little-endian bytes sit in the trailing binary region at `off`. Building it
/// once and broadcasting `Bytes` means every connected tab is a refcount bump
/// (like the old `Arc<str>`), and the big arrays never become a `Value` tree or
/// decimal text — the whole point of the WebSocket switch.
fn assemble(header: &Value, payloads: &[Cow<[u8]>]) -> Bytes {
    let json = serde_json::to_vec(header).expect("serialize frame header");
    let bin_len: usize = payloads.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(4 + json.len() + bin_len);
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    // Append each array's raw bytes verbatim — one memcpy per payload into the
    // frame, no per-element work. Order matches the `off`s baked into the JSON.
    for p in payloads {
        out.extend_from_slice(p);
    }
    Bytes::from(out)
}

/// A JSON-only message (no binary region): control frames like `subscribed`
/// and `pump_metrics`.
fn control_frame(header: Value) -> Bytes {
    assemble(&header, &[])
}

/// One coalesced `event_batch` frame: every event the bridge collected in this
/// window, its large arrays split out into the binary region. `off` tracks each
/// array's offset within that region for the `__bin__` descriptors.
fn event_batch_frame(events: &[Arc<Event>]) -> Bytes {
    let mut payloads: Vec<Cow<[u8]>> = Vec::with_capacity(events.len());
    let mut off = 0usize;
    let mut json_events = Vec::with_capacity(events.len());
    for ev in events {
        json_events.push(event_json_bin(ev, &mut payloads, &mut off));
    }
    let header = json!({"kind": "event_batch", "events": json_events});
    assemble(&header, &payloads)
}

fn metrics_json(snap: &PumpSnapshot) -> Value {
    json!({
        "kind": "pump_metrics",
        "events": snap.events,
        "error_events": snap.error_events,
        "batches": snap.batches,
        "batch_rows_max": snap.batch_rows_max,
        "sink_missed": snap.sink_missed,
        "active_subscriptions": snap.active_subscriptions,
        "subscribe_failures": snap.subscribe_failures,
        "heartbeat_losses": snap.heartbeat_losses,
        "keepalive_rebuilds": snap.keepalive_rebuilds,
    })
}

/// The event envelope shared by the REST ([`event_json`]) and WebSocket
/// ([`event_json_bin`]) shapes. Only the `EventValue::Attribute` arm legitimately
/// diverges (inline JSON vs binary descriptor), so `render_attr` supplies that
/// one arm and every other arm plus the outer `{kind,via,device,attr_name}`
/// wrapper is defined once here.
fn event_json_with<'a>(ev: &'a Event, render_attr: impl FnOnce(&'a Attribute) -> Value) -> Value {
    let value = match &ev.value {
        EventValue::Attribute(a) => json!({"kind": "attribute", "attribute": render_attr(a)}),
        EventValue::AttributeValue3(_) => {
            json!({"kind": "attribute_v3", "note": "legacy carrier, not decoded further"})
        }
        EventValue::AttributeValue2(_) => {
            json!({"kind": "attribute_v2", "note": "legacy carrier, not decoded further"})
        }
        EventValue::Config(c) => json!({"kind": "config", "config": attribute_config_to_json(c)}),
        EventValue::DataReady(d) => json!({"kind": "data_ready", "name": d.name, "ctr": d.ctr}),
        EventValue::InterfaceChange(_) => json!({"kind": "interface_change"}),
        EventValue::Pipe(_) => json!({"kind": "pipe"}),
        EventValue::Errors(e) => json!({
            "kind": "errors",
            "errors": e.errors.iter().map(|err| json!({"reason": err.reason, "desc": err.desc})).collect::<Vec<_>>(),
        }),
    };
    json!({
        "kind": "event",
        "via": "pump",
        "device": ev.device.as_ref(),
        "attr_name": ev.attr_name.as_ref(),
        "value": value,
    })
}

/// Self-contained JSON for the REST paths (`/api/pump/last_values`): arrays
/// stay inline number arrays.
pub fn event_json(ev: &Event) -> Value {
    event_json_with(ev, attribute_to_json)
}

/// [`event_json`] for the WebSocket frame: an attribute's large arrays route
/// through [`attribute_to_json_bin`], pushing their raw bytes into `payloads`
/// and leaving a `__bin__` descriptor in the JSON.
fn event_json_bin<'a>(ev: &'a Event, payloads: &mut Vec<Cow<'a, [u8]>>, off: &mut usize) -> Value {
    event_json_with(ev, |a| attribute_to_json_bin(a, payloads, off))
}
