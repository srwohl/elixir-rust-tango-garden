//! Subscription management — the "callback vs. large-array" duality docs/18
//! §5 designs for, both demonstrated live:
//!
//! - [`EventHub::start_stream`]: one attribute, its own [`EventStream`],
//!   a task looping `stream.next().await` ("push"/callback mode) that
//!   forwards every event into the SSE broadcast. Dropping the task's
//!   `EventStream` (via `abort`) unsubscribes.
//! - [`EventHub::start_sink`]: many attributes on one device feeding a
//!   single [`EventSink`], swept with [`EventSink::next_batch`] ("pull"
//!   mode, row-capped and age-capped rather than a fixed timer) — the
//!   large-array pattern, demonstrated at device scale instead of hundreds.
//!
//! Both funnel into one `broadcast::Sender<Value>` the web layer exposes as
//! Server-Sent Events, so the browser sees live pushes either way.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;

use tango_client::{DeviceProxy, Event, EventSink, EventType, EventValue};

use crate::tango_json::{attribute_config_to_json, attribute_to_json};

/// A live per-attribute subscription, tracked alongside its task so the
/// server stays the source of truth for "what's currently subscribed" —
/// the browser re-syncs from [`EventHub::list_streams`] on every device
/// view instead of trying to remember it perfectly client-side (which a
/// page reload, or switching devices and back, would otherwise desync).
struct StreamEntry {
    device: String,
    attr: String,
    event_type: String,
    handle: JoinHandle<()>,
}

pub struct EventHub {
    tx: broadcast::Sender<Value>,
    streams: Mutex<HashMap<u64, StreamEntry>>,
    sinks: Mutex<HashMap<String, JoinHandle<()>>>,
    next_id: AtomicU64,
}

impl EventHub {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(4096);
        EventHub {
            tx,
            streams: Mutex::new(HashMap::new()),
            sinks: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn feed(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    /// Subscribe one attribute, forwarding every event to the SSE feed
    /// (`next().await` in a loop — "callback mode"). Returns the id used to
    /// [`Self::stop_stream`] it later.
    pub async fn start_stream(
        &self,
        device_label: String,
        proxy: DeviceProxy,
        attr: String,
        event_type: EventType,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let tx = self.tx.clone();
        let (dev, at, et) = (
            device_label.clone(),
            attr.clone(),
            format!("{event_type:?}"),
        );
        let handle = tokio::spawn(async move {
            let mut stream = match proxy.subscribe_event(&attr, event_type, 256).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx.send(json!({
                        "kind": "sub_error", "sub_id": id, "device": device_label,
                        "attr": attr, "error": format!("{e:?}"),
                    }));
                    return;
                }
            };
            let _ = tx.send(json!({
                "kind": "subscribed", "sub_id": id, "device": device_label,
                "attr": attr, "event_type": format!("{event_type:?}"),
            }));
            while let Some(ev) = stream.next().await {
                let _ = tx.send(event_json(id, "stream", &ev));
            }
        });
        self.streams.lock().await.insert(
            id,
            StreamEntry {
                device: dev,
                attr: at,
                event_type: et,
                handle,
            },
        );
        id
    }

    pub async fn stop_stream(&self, id: u64) -> bool {
        match self.streams.lock().await.remove(&id) {
            Some(entry) => {
                entry.handle.abort();
                true
            }
            None => false,
        }
    }

    /// Every subscription currently running for `device` — `(sub_id, attr,
    /// event_type)` — the source of truth a client re-syncs its per-row
    /// Sub/Unsub button state from, instead of trying to keep its own
    /// bookkeeping perfectly in step with a server that may have restarted,
    /// or a UI that switched devices and back.
    pub async fn list_streams(&self, device: &str) -> Vec<(u64, String, String)> {
        self.streams
            .lock()
            .await
            .iter()
            .filter(|(_, entry)| entry.device == device)
            .map(|(id, entry)| (*id, entry.attr.clone(), entry.event_type.clone()))
            .collect()
    }

    /// Subscribe every attribute in `attrs` (tolerating per-attribute
    /// failure — an unpolled attribute commonly faults here) into one shared
    /// [`EventSink`] for `device_name`, swept with `next_batch(max_rows,
    /// max_age)` ("pull mode", docs/18 §5's large-array case run at device
    /// scale) — every sweep is reported back over SSE as its own
    /// `sink_batch` message (row count, elapsed time, missed count) so a
    /// caller can actually observe the batching behavior instead of only
    /// the individual events it collected.
    pub async fn start_sink(
        &self,
        device_name: String,
        proxy: DeviceProxy,
        attrs: Vec<String>,
        event_type: EventType,
        max_rows: usize,
        max_age: Duration,
    ) -> Result<Value, String> {
        {
            let sinks = self.sinks.lock().await;
            if sinks.contains_key(&device_name) {
                return Err(format!("{device_name} already has a running sink"));
            }
        }

        let sink = EventSink::with_capacity(8192);
        let sink_handle = sink.handle();
        let mut subscribed = Vec::new();
        let mut failed = Vec::new();
        for attr in attrs {
            match proxy
                .subscribe_event_into(&attr, event_type, &sink_handle)
                .await
            {
                Ok(_id) => subscribed.push(attr),
                Err(e) => failed.push(json!({"attr": attr, "error": format!("{e:?}")})),
            }
        }
        if subscribed.is_empty() {
            return Err(
                "no attribute of this device could be subscribed into the sink".to_string(),
            );
        }

        let tx = self.tx.clone();
        let dev_label = device_name.clone();
        let handle = tokio::spawn(async move {
            let mut sink = sink;
            loop {
                let sweep_start = std::time::Instant::now();
                let drained = sink.next_batch(max_rows, max_age).await;
                let elapsed_ms = sweep_start.elapsed().as_millis() as u64;
                let count = drained.events.len();
                for ev in drained.events {
                    let _ = tx.send(event_json(0, "sink", &ev));
                }
                let _ = tx.send(json!({
                    "kind": "sink_batch", "device": dev_label, "count": count,
                    "elapsed_ms": elapsed_ms, "missed": drained.missed,
                }));
            }
        });
        self.sinks.lock().await.insert(device_name, handle);
        Ok(json!({"subscribed": subscribed, "failed": failed}))
    }

    pub async fn stop_sink(&self, device_name: &str) -> bool {
        match self.sinks.lock().await.remove(device_name) {
            Some(h) => {
                h.abort();
                true
            }
            None => false,
        }
    }
}

fn event_json(sub_id: u64, via: &str, ev: &Event) -> Value {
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
        "via": via,
        "sub_id": sub_id,
        "device": ev.device,
        "attr_name": ev.attr_name,
        "value": value,
    })
}
