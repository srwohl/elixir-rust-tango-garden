//! Per-stage counters, mirroring the metrics `hdbpp-ts-ingest`'s
//! `PullIngestor` proved indispensable for operating a high-rate ingestor
//! (recv/written eps, queue pressure, flush timing, subscription health) —
//! here as plain atomics updated inline by the pump/manager/output tasks and
//! read as a coherent-enough [`PumpSnapshot`] whenever a caller asks.
//! Deliberately no timer task of its own: rates are for the caller to derive
//! from two snapshots, the way the C++ dashboard derived eps from two report
//! ticks.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Counters owned by the pipeline as a whole (pump + manager). All updates
/// `Relaxed`: these are statistics, never synchronization.
#[derive(Debug, Default)]
pub(crate) struct PumpMetrics {
    /// Events dispatched by the pump, including error events.
    pub events: AtomicU64,
    /// The subset of `events` that were `EventValue::Errors` (device
    /// exceptions, heartbeat-loss synthetics).
    pub error_events: AtomicU64,
    /// Batches dispatched by the pump.
    pub batches: AtomicU64,
    /// Largest single batch dispatched.
    pub batch_rows_max: AtomicU64,
    /// Events dropped at the ingest edge (consumer actor `try_send` found
    /// the sink full) — the one place this pipeline ever loses data, by
    /// design (see the crate doc's backpressure rule).
    pub sink_missed: AtomicU64,
    /// Subscriptions currently live (gauge).
    pub active_subscriptions: AtomicU64,
    /// Subscribe/resubscribe attempts that failed (will be retried).
    pub subscribe_failures: AtomicU64,
    /// Heartbeat-loss events the pump reported to the manager (deduped per
    /// batch, so one loss counts once per batch it appears in, not once per
    /// synthetic error event).
    pub heartbeat_losses: AtomicU64,
    /// Live subscriptions torn down and re-queued because a keep-alive
    /// confirmation came back with a different rendezvous (server restart
    /// detected without ever seeing the heartbeat-loss event).
    pub keepalive_rebuilds: AtomicU64,
    /// Keep-alive confirmations that failed outright (device unreachable at
    /// confirm time) — informational; the heartbeat/resubscribe machinery
    /// owns acting on it.
    pub keepalive_failures: AtomicU64,
}

/// Counters for one durable output's writer task.
#[derive(Debug)]
pub(crate) struct OutputMetrics {
    pub name: String,
    /// Batches flushed successfully.
    pub batches: AtomicU64,
    /// Rows flushed successfully.
    pub rows: AtomicU64,
    /// Batches whose `flush` returned an error — that batch is dropped
    /// (counted, logged), matching `PullIngestor::writer_loop`'s policy; an
    /// output that wants retries implements them inside its own `flush`.
    pub errors: AtomicU64,
    pub flush_us_total: AtomicU64,
    pub flush_us_max: AtomicU64,
}

impl OutputMetrics {
    pub fn new(name: String) -> Self {
        Self {
            name,
            batches: AtomicU64::new(0),
            rows: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            flush_us_total: AtomicU64::new(0),
            flush_us_max: AtomicU64::new(0),
        }
    }
}

/// Bump an atomic max — `fetch_max` spelled once.
pub(crate) fn record_max(slot: &AtomicU64, value: u64) {
    slot.fetch_max(value, Ordering::Relaxed);
}

/// A point-in-time copy of every counter, cheap to take and free of any
/// lock the hot path could contend on.
#[derive(Debug, Clone)]
pub struct PumpSnapshot {
    pub events: u64,
    pub error_events: u64,
    pub batches: u64,
    pub batch_rows_max: u64,
    pub sink_missed: u64,
    pub active_subscriptions: u64,
    pub subscribe_failures: u64,
    pub heartbeat_losses: u64,
    pub keepalive_rebuilds: u64,
    pub keepalive_failures: u64,
    pub outputs: Vec<OutputSnapshot>,
}

#[derive(Debug, Clone)]
pub struct OutputSnapshot {
    pub name: String,
    pub batches: u64,
    pub rows: u64,
    pub errors: u64,
    pub flush_us_avg: u64,
    pub flush_us_max: u64,
}

pub(crate) fn snapshot(pump: &PumpMetrics, outputs: &[Arc<OutputMetrics>]) -> PumpSnapshot {
    let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
    PumpSnapshot {
        events: load(&pump.events),
        error_events: load(&pump.error_events),
        batches: load(&pump.batches),
        batch_rows_max: load(&pump.batch_rows_max),
        sink_missed: load(&pump.sink_missed),
        active_subscriptions: load(&pump.active_subscriptions),
        subscribe_failures: load(&pump.subscribe_failures),
        heartbeat_losses: load(&pump.heartbeat_losses),
        keepalive_rebuilds: load(&pump.keepalive_rebuilds),
        keepalive_failures: load(&pump.keepalive_failures),
        outputs: outputs
            .iter()
            .map(|o| {
                let batches = load(&o.batches);
                OutputSnapshot {
                    name: o.name.clone(),
                    batches,
                    rows: load(&o.rows),
                    errors: load(&o.errors),
                    flush_us_avg: load(&o.flush_us_total).checked_div(batches).unwrap_or(0),
                    flush_us_max: load(&o.flush_us_max),
                }
            })
            .collect(),
    }
}
