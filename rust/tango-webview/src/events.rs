//! Event plumbing, rebased onto `tango-pump` (docs/19): this app no longer
//! owns any subscription lifecycle of its own — every Sub button and every
//! device-wide "sink" panel is a `pump.add(AttrSpec)`, every Unsub a
//! `pump.remove(id)`, and the pump's manager supplies what the old
//! hand-rolled `EventHub` never had: retry-forever on unreachable
//! attributes, heartbeat-loss rebuilds, and the keep-alive re-confirmation
//! a Tango server requires of any subscription held longer than ~10
//! minutes (exactly the bug a long-lived browser tab would have hit).
//!
//! Two bridge tasks feed the SSE bus: one forwards the pump's `live_feed`
//! (every event, decoded once, shared as `Arc<Event>`) as `event` messages;
//! one publishes a `pump_metrics` snapshot every couple of seconds so the
//! ingest pipeline's own health (batches, rows, ingest drops, live/pending
//! subscriptions) is visible in the browser — the webview twin of
//! `PullIngestor`'s terminal dashboard.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex};

use tango_client::{Event, EventType, EventValue};
use tango_pump::{AttrSpec, EntryId, Pump, PumpSnapshot};

use crate::tango_json::{attribute_config_to_json, attribute_to_json};

/// How often the `pump_metrics` SSE message is published.
const METRICS_INTERVAL: Duration = Duration::from_secs(2);

pub struct EventHub {
    tx: broadcast::Sender<Value>,
    pump: Arc<Pump>,
    /// The entry ids each device-wide "sink" panel added, so `stop_sink`
    /// can remove exactly its own group (individual Sub-button
    /// subscriptions are tracked by the pump itself, not here).
    sink_groups: Mutex<HashMap<String, Vec<EntryId>>>,
}

impl EventHub {
    pub fn new(pump: Arc<Pump>) -> Self {
        let (tx, _rx) = broadcast::channel(4096);

        let mut feed = pump
            .live_feed()
            .expect("AppState builds the pump with live_tap");
        let event_tx = tx.clone();
        tokio::spawn(async move {
            loop {
                match feed.recv().await {
                    Ok(ev) => {
                        let _ = event_tx.send(event_json(&ev));
                    }
                    // Lagged just means no SSE client kept up — the feed
                    // itself is fine, keep forwarding from wherever it is.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });

        let metrics_pump = Arc::clone(&pump);
        let metrics_tx = tx.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(METRICS_INTERVAL);
            loop {
                tick.tick().await;
                let _ = metrics_tx.send(metrics_json(&metrics_pump.metrics()));
            }
        });

        EventHub {
            tx,
            pump,
            sink_groups: Mutex::new(HashMap::new()),
        }
    }

    pub fn feed(&self) -> broadcast::Receiver<Value> {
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
        let _ = self.tx.send(json!({
            "kind": "subscribed", "sub_id": id, "device": device,
            "attr": attr, "event_type": format!("{event_type:?}"),
        }));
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

pub fn event_json(ev: &Event) -> Value {
    let value = match &ev.value {
        EventValue::Attribute(a) => json!({"kind": "attribute", "attribute": attribute_to_json(a)}),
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
        "device": ev.device,
        "attr_name": ev.attr_name,
        "value": value,
    })
}
