//! High-rate event ingest pipeline: many subscriptions → one
//! [`tango_client::EventSink`] → one pump task → fan-out to heterogeneous
//! output legs. The tokio-native successor to the `hdbpp-ts-ingest`
//! `PullIngestor` pattern (moodycamel queue + weighted round-robin
//! `get_events` scan + writer thread), with the scan loop gone entirely —
//! the consumer actor push-merges every subscription's decode into the sink,
//! so there is nothing to sweep.
//!
//! ```text
//! Tango servers ══ZMQ══▶ consumer actor (recv + decode once → Arc)
//!                              │ try_send, missed++ on full  ← the ONLY loss point
//!                              ▼
//!                     EventSink (bounded mpsc)
//!                              │ rows-or-age batching
//!                              ▼
//!                        pump (one task)
//!         ┌──────────────┬──────────────────┬────────────────────┐
//!         ▼              ▼                  ▼                    ▼
//!   bounded mpsc     broadcast          broadcast           LastValues
//!   BatchOutput      live_feed()        conflated_feed()    (query cache)
//!   writer tasks     (every event)      (latest per attr
//!   (DB, Kafka, …)                       per batch)
//! ```
//!
//! The rules that make this correct at rate:
//!
//! 1. **The pump never awaits a slow leg it shouldn't.** Durable outputs
//!    get bounded channels and their own writer task; live consumers get
//!    `broadcast` where lagging skips (right for a UI); queries read the
//!    [`LastValues`] cache, which isn't a queue at all.
//! 2. **Backpressure resolves at ingest, deliberately.** A stalled durable
//!    output back-pressures the pump; the sink fills; the consumer actor's
//!    `try_send` counts misses. Bounded memory, loss counted at exactly one
//!    place — versus `PullIngestor`'s grow-forever queue.
//! 3. **Decode and lift once, `Arc` everywhere.** One decode in the actor,
//!    one canonical lift in the sink drain, one `Arc<Event>` per event
//!    shared by every leg.
//! 4. **Lifecycle is one manager, not N supervisors** (see
//!    [`crate::manager`]): bulk subscribe with bounded concurrency, retry
//!    forever, heartbeat-loss rebuild, and the keep-alive re-confirmation a
//!    Tango server requires of any long-lived subscription.
//!
//! ```no_run
//! # async fn demo() -> Result<(), String> {
//! use std::time::Duration;
//! use tango_pump::{AttrSpec, PumpBuilder};
//! use tango_client::EventType;
//!
//! let pump = PumpBuilder::new()
//!     .subscribe("sys/tg_test/1/double_scalar", EventType::Periodic)?
//!     .subscribe("sys/tg_test/1/long_scalar", EventType::Periodic)?
//!     .batch(5000, Duration::from_millis(250))
//!     .live_tap(4096)
//!     .last_values()
//!     .start();
//!
//! let mut feed = pump.live_feed().unwrap();
//! while let Ok(ev) = feed.recv().await {
//!     println!("{}/{}: {:?}", ev.device, ev.attr_name, ev.value);
//! }
//! # Ok(()) }
//! ```

mod cache;
mod manager;
mod metrics;
mod output;
mod pump;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

use tango_client::{Event, EventSink, EventType};

pub use cache::LastValues;
pub use manager::{EntryId, SubscriptionInfo};
pub use metrics::{OutputSnapshot, PumpSnapshot};
pub use output::{Batch, BatchOutput, BoxError};

use manager::ManagerConfig;
use metrics::{OutputMetrics, PumpMetrics};
use pump::Legs;

/// One subscription the pipeline maintains: an attribute and which event
/// type to ask its server for.
#[derive(Debug, Clone)]
pub struct AttrSpec {
    pub device: String,
    pub attr: String,
    pub event_type: EventType,
}

impl AttrSpec {
    /// Split `"domain/family/member/attribute"` at the last `/` — the same
    /// convention `PullIngestor::parse_attribute_name` used (minus the
    /// `tango://host` prefix, which this stack resolves via `TANGO_HOST`).
    pub fn parse(full: &str, event_type: EventType) -> Result<Self, String> {
        match full.rsplit_once('/') {
            Some((device, attr)) if !device.contains('/') || attr.is_empty() => Err(format!(
                "attribute must be <device>/<attribute> with a 3-part device name: {full:?}"
            )),
            Some((device, attr)) => Ok(Self {
                device: device.to_string(),
                attr: attr.to_string(),
                event_type,
            }),
            None => Err(format!(
                "attribute must be <device>/<attribute>, got {full:?}"
            )),
        }
    }
}

/// How the pump batches: dispatch when `max_rows` events are collected or
/// `max_age` has passed since the batch's first event, whichever comes
/// first — `PullIngestor`'s `max_batch_rows`/`max_batch_age_ms`.
pub(crate) struct PumpConfig {
    pub max_rows: usize,
    pub max_age: Duration,
}

type OutputSpawn =
    Box<dyn FnOnce(mpsc::Receiver<Batch>, Arc<OutputMetrics>) -> JoinHandle<()> + Send>;

pub struct PumpBuilder {
    specs: Vec<AttrSpec>,
    sink_capacity: usize,
    max_rows: usize,
    max_age: Duration,
    output_queue: usize,
    subscribe_concurrency: usize,
    retry_interval: Duration,
    keepalive_interval: Duration,
    outputs: Vec<(String, OutputSpawn)>,
    live_capacity: Option<usize>,
    conflated_capacity: Option<usize>,
    last_values: bool,
}

impl Default for PumpBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PumpBuilder {
    pub fn new() -> Self {
        Self {
            specs: Vec::new(),
            sink_capacity: 65_536,
            max_rows: 5_000,
            max_age: Duration::from_millis(250),
            output_queue: 8,
            subscribe_concurrency: 8,
            retry_interval: Duration::from_secs(5),
            // Tango servers expire un-reconfirmed subscriptions after 600s
            // (cppTango's EVENT_RESUBSCRIBE_PERIOD); a third of that keeps
            // two whole confirmations inside every server window.
            keepalive_interval: Duration::from_secs(200),
            outputs: Vec::new(),
            live_capacity: None,
            conflated_capacity: None,
            last_values: false,
        }
    }

    /// Add one attribute by full name (`"sys/tg_test/1/double_scalar"`).
    pub fn subscribe(mut self, full_name: &str, event_type: EventType) -> Result<Self, String> {
        self.specs.push(AttrSpec::parse(full_name, event_type)?);
        Ok(self)
    }

    /// Add pre-built specs (a config file's worth at once).
    pub fn attributes(mut self, specs: impl IntoIterator<Item = AttrSpec>) -> Self {
        self.specs.extend(specs);
        self
    }

    /// Capacity of the ingest sink — the bounded channel every subscription
    /// feeds, and the only place events are ever dropped (counted in
    /// [`PumpSnapshot::sink_missed`]). Size it for the worst stall a
    /// durable output is allowed to cause: `capacity / peak_eps` seconds.
    pub fn sink_capacity(mut self, capacity: usize) -> Self {
        self.sink_capacity = capacity.max(1);
        self
    }

    /// See [`PumpConfig`]: dispatch at `max_rows` events or `max_age` after
    /// the batch's first event, whichever comes first.
    pub fn batch(mut self, max_rows: usize, max_age: Duration) -> Self {
        self.max_rows = max_rows.max(1);
        self.max_age = max_age;
        self
    }

    /// How many whole batches a durable output's channel holds before the
    /// pump blocks on it (backpressure, crate doc rule 2).
    pub fn output_queue(mut self, batches: usize) -> Self {
        self.output_queue = batches.max(1);
        self
    }

    /// How many devices the manager connects/subscribes concurrently during
    /// bulk subscribe and retry passes (`PullIngestor`'s
    /// `subscribe_concurrency`).
    pub fn subscribe_concurrency(mut self, devices: usize) -> Self {
        self.subscribe_concurrency = devices.max(1);
        self
    }

    /// Pace of retries for attributes that failed to subscribe and rebuilds
    /// after heartbeat loss.
    pub fn retry_interval(mut self, interval: Duration) -> Self {
        self.retry_interval = interval;
        self
    }

    /// How often every live subscription is re-confirmed with its server
    /// (see [`tango_client::DeviceProxy::confirm_event_subscription`] for
    /// why this must happen at all). Must stay well under the server's
    /// ~600s subscription expiry.
    pub fn keepalive_interval(mut self, interval: Duration) -> Self {
        self.keepalive_interval = interval;
        self
    }

    /// Attach a durable output: its own writer task, its own bounded queue
    /// of whole batches, backpressure into the pump when it stalls.
    pub fn output<O: BatchOutput>(mut self, output: O) -> Self {
        let name = output.name().to_string();
        self.outputs.push((
            name,
            Box::new(move |rx, metrics| tokio::spawn(output::run_output(output, rx, metrics))),
        ));
        self
    }

    /// Attach the per-event live broadcast ([`Pump::live_feed`]) with this
    /// ring capacity. Lossy by lag — right for SSE/WebSocket/LiveView fans.
    pub fn live_tap(mut self, capacity: usize) -> Self {
        self.live_capacity = Some(capacity.max(1));
        self
    }

    /// Attach the conflated broadcast ([`Pump::conflated_feed`]): latest
    /// event per attribute per batch — UI frame rate instead of event rate.
    pub fn conflated_tap(mut self, capacity: usize) -> Self {
        self.conflated_capacity = Some(capacity.max(1));
        self
    }

    /// Maintain the [`LastValues`] cache ([`Pump::last_values`]) — the
    /// query leg (GraphQL/REST "current value" reads, no device traffic).
    pub fn last_values(mut self) -> Self {
        self.last_values = true;
        self
    }

    /// Spawn the pipeline: manager (subscribes everything, keeps it
    /// subscribed), pump, and one writer task per attached output. Returns
    /// immediately — subscriptions connect in the background and retry
    /// forever, so a down device at startup delays nothing else
    /// (`subscribe_event_stateless` semantics, fleet-wide).
    ///
    /// Must be called within a tokio runtime.
    pub fn start(self) -> Pump {
        let sink = EventSink::with_capacity(self.sink_capacity);
        let sink_handle = sink.handle();

        let metrics = Arc::new(PumpMetrics::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (mgr_tx, mgr_rx) = mpsc::channel(1024);
        // The handle keeps its own sender for the runtime add/remove/list
        // API; the pump task's clone is for heartbeat-loss reports.
        let mgr_tx2 = mgr_tx.clone();

        let mut output_channels = Vec::with_capacity(self.outputs.len());
        let mut output_metrics = Vec::with_capacity(self.outputs.len());
        let mut output_tasks = Vec::with_capacity(self.outputs.len());
        for (name, spawn) in self.outputs {
            let m = Arc::new(OutputMetrics::new(name));
            let (tx, rx) = mpsc::channel(self.output_queue);
            output_tasks.push(spawn(rx, Arc::clone(&m)));
            output_channels.push((tx, Arc::clone(&m)));
            output_metrics.push(m);
        }

        let live = self.live_capacity.map(|c| broadcast::channel(c).0);
        let conflated = self.conflated_capacity.map(|c| broadcast::channel(c).0);
        let cache = self.last_values.then(LastValues::default);

        let manager = tokio::spawn(manager::run_manager(
            self.specs,
            sink_handle,
            mgr_rx,
            shutdown_rx.clone(),
            ManagerConfig {
                subscribe_concurrency: self.subscribe_concurrency,
                retry_interval: self.retry_interval,
                keepalive_interval: self.keepalive_interval,
            },
            Arc::clone(&metrics),
        ));

        let pump = tokio::spawn(pump::run_pump(
            sink,
            PumpConfig {
                max_rows: self.max_rows,
                max_age: self.max_age,
            },
            Legs {
                outputs: output_channels,
                live: live.clone(),
                conflated: conflated.clone(),
                cache: cache.clone(),
            },
            Arc::clone(&metrics),
            mgr_tx,
            shutdown_rx,
        ));

        Pump {
            live,
            conflated,
            cache,
            metrics,
            output_metrics,
            mgr: mgr_tx2,
            shutdown: shutdown_tx,
            manager,
            pump,
            outputs: output_tasks,
        }
    }
}

/// The pipeline handle was dropped or shut down — its manager task is gone,
/// so no runtime subscription change can be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PumpClosed;

impl std::fmt::Display for PumpClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the pump's manager task has ended")
    }
}

impl std::error::Error for PumpClosed {}

/// A running pipeline. Dropping it without [`Self::shutdown`] also stops
/// everything (the tasks watch for the shutdown channel closing), but skips
/// the graceful final drain-and-flush ordering — call `shutdown` when the
/// durable outputs matter.
pub struct Pump {
    live: Option<broadcast::Sender<Arc<Event>>>,
    conflated: Option<broadcast::Sender<Arc<Event>>>,
    cache: Option<LastValues>,
    metrics: Arc<PumpMetrics>,
    output_metrics: Vec<Arc<OutputMetrics>>,
    mgr: mpsc::Sender<manager::ManagerMsg>,
    shutdown: watch::Sender<bool>,
    manager: JoinHandle<()>,
    pump: JoinHandle<()>,
    outputs: Vec<JoinHandle<()>>,
}

impl Pump {
    /// Add one subscription at runtime — the manager registers it, attempts
    /// its first connect immediately, and from then on treats it exactly
    /// like a builder-time spec (retry forever, rebuild on heartbeat loss,
    /// keep-alive). Returns the stable [`EntryId`] to later
    /// [`Self::remove`] it with; whether it is actually connected yet shows
    /// in [`Self::subscriptions`] (an unreachable attribute is accepted and
    /// retried, never an error here — `subscribe_event_stateless`
    /// semantics).
    pub async fn add(&self, spec: AttrSpec) -> Result<EntryId, PumpClosed> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.mgr
            .send(manager::ManagerMsg::Add { spec, reply })
            .await
            .map_err(|_| PumpClosed)?;
        rx.await.map_err(|_| PumpClosed)
    }

    /// Remove a subscription added at build time or via [`Self::add`]:
    /// unsubscribes its wire subscription (if currently live) and stops
    /// retrying it. `false` if the id was already gone.
    pub async fn remove(&self, id: EntryId) -> Result<bool, PumpClosed> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.mgr
            .send(manager::ManagerMsg::Remove { id, reply })
            .await
            .map_err(|_| PumpClosed)?;
        rx.await.map_err(|_| PumpClosed)
    }

    /// Every subscription the pipeline currently maintains, with its live/
    /// pending status — the source of truth an interactive consumer re-syncs
    /// its UI from (ordered by [`EntryId`], i.e. insertion order).
    pub async fn subscriptions(&self) -> Result<Vec<SubscriptionInfo>, PumpClosed> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.mgr
            .send(manager::ManagerMsg::List { reply })
            .await
            .map_err(|_| PumpClosed)?;
        rx.await.map_err(|_| PumpClosed)
    }

    /// Every event, in arrival order — `None` unless the builder attached
    /// [`PumpBuilder::live_tap`]. Each call gets an independent receiver;
    /// a receiver that falls behind skips (broadcast lag), it never stalls
    /// the pump.
    pub fn live_feed(&self) -> Option<broadcast::Receiver<Arc<Event>>> {
        self.live.as_ref().map(|tx| tx.subscribe())
    }

    /// Latest event per attribute per batch — `None` unless the builder
    /// attached [`PumpBuilder::conflated_tap`].
    pub fn conflated_feed(&self) -> Option<broadcast::Receiver<Arc<Event>>> {
        self.conflated.as_ref().map(|tx| tx.subscribe())
    }

    /// The query cache — `None` unless the builder enabled
    /// [`PumpBuilder::last_values`]. Clone it into whatever serves queries.
    pub fn last_values(&self) -> Option<LastValues> {
        self.cache.clone()
    }

    pub fn metrics(&self) -> PumpSnapshot {
        metrics::snapshot(&self.metrics, &self.output_metrics)
    }

    /// Graceful stop, in `PullIngestor::run`'s tail order: stop the manager
    /// (no rebuilds mid-teardown), let the pump dispatch what it holds and
    /// final-drain the sink, drop the sink (unsubscribing everything), then
    /// wait for every writer task to flush its queued batches. Returns the
    /// final metrics.
    pub async fn shutdown(self) -> PumpSnapshot {
        let _ = self.shutdown.send(true);
        let _ = self.manager.await;
        let _ = self.pump.await;
        for task in self.outputs {
            let _ = task.await;
        }
        metrics::snapshot(&self.metrics, &self.output_metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_spec_parse_splits_at_the_last_slash() {
        let spec = AttrSpec::parse("sys/tg_test/1/double_scalar", EventType::Periodic).unwrap();
        assert_eq!(spec.device, "sys/tg_test/1");
        assert_eq!(spec.attr, "double_scalar");
    }

    #[test]
    fn attr_spec_parse_rejects_short_names() {
        assert!(AttrSpec::parse("double_scalar", EventType::Periodic).is_err());
        assert!(AttrSpec::parse("dev/attr", EventType::Periodic).is_err());
        assert!(AttrSpec::parse("sys/tg_test/1/", EventType::Periodic).is_err());
    }
}
