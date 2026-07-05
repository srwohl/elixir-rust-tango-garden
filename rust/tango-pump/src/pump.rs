//! The pump task — the single stage between the ingest sink and every
//! output leg. One loop: collect a bounded batch (rows-or-age, the
//! `PullIngestor::writer_loop` shape), lift it into shared `Arc<Event>`s
//! once, then fan out by policy — durable outputs get the whole batch over
//! their bounded channels (`send().await`: backpressure, crate doc rule 2),
//! live taps get per-event / conflated broadcasts (lossy by lag, rule 1),
//! the last-value cache gets one write-lock update per batch (rule 3).
//!
//! The batching is re-implemented here rather than delegated to
//! [`EventSink::next_batch`] for one reason: shutdown. `next_batch` buffers
//! events in a local `Vec` inside its future, so cancelling it (a `select!`
//! against a shutdown signal) would drop however many events it had already
//! collected. This loop only ever parks inside `sink.next()` — an `mpsc`
//! recv, cancel-safe by construction — so a shutdown signal can never lose
//! an event that already reached the sink: whatever was batched is
//! dispatched, then a final non-blocking `drain()` sweeps the rest, and
//! only then does the sink drop (which is what unsubscribes everything) —
//! the same drain-then-unsubscribe-then-flush shutdown ordering
//! `PullIngestor::run`'s tail spells out imperatively.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::Instant;

use tango_client::{Event, EventSink, EventValue, HEARTBEAT_TIMEOUT_REASON};

use crate::manager::ManagerMsg;
use crate::metrics::{record_max, OutputMetrics, PumpMetrics};
use crate::output::Batch;
use crate::LastValues;
use crate::PumpConfig;

/// Every leg the pump fans out to. Owned by the pump task: when the pump
/// ends, dropping this drops every output's sender, which is what tells the
/// writer tasks to flush their queues and exit.
pub(crate) struct Legs {
    pub outputs: Vec<(mpsc::Sender<Batch>, Arc<OutputMetrics>)>,
    pub live: Option<broadcast::Sender<Arc<Event>>>,
    pub conflated: Option<broadcast::Sender<Arc<Event>>>,
    pub cache: Option<LastValues>,
}

/// Whether this event is the consumer actor's synthetic heartbeat-loss
/// signal — the pump's cue to tell the manager to rebuild that
/// subscription.
fn is_heartbeat_loss(ev: &Event) -> bool {
    matches!(&ev.value, EventValue::Errors(failed)
        if failed.errors.iter().any(|e| e.reason == HEARTBEAT_TIMEOUT_REASON))
}

pub(crate) async fn run_pump(
    mut sink: EventSink,
    cfg: PumpConfig,
    legs: Legs,
    metrics: Arc<PumpMetrics>,
    mgr_tx: mpsc::Sender<ManagerMsg>,
    mut shutdown: watch::Receiver<bool>,
) {
    let max_rows = cfg.max_rows.max(1);
    'outer: loop {
        // Park for the first event of the next batch — or shutdown
        // (`changed()` erroring means the `Pump` handle was dropped, same
        // signal).
        let first = tokio::select! {
            _ = shutdown.changed() => break 'outer,
            ev = sink.next() => match ev {
                Some(ev) => ev,
                None => break 'outer, // consumer actor gone: process is ending
            },
        };

        let mut batch: Vec<Arc<Event>> = Vec::with_capacity(max_rows.min(4096));
        batch.push(Arc::new(first));
        let deadline = Instant::now() + cfg.max_age;
        let mut stop = false;
        while batch.len() < max_rows {
            tokio::select! {
                _ = shutdown.changed() => { stop = true; break }
                _ = tokio::time::sleep_until(deadline) => break,
                ev = sink.next() => match ev {
                    Some(ev) => batch.push(Arc::new(ev)),
                    None => { stop = true; break }
                },
            }
        }

        metrics
            .sink_missed
            .fetch_add(sink.take_missed(), Ordering::Relaxed);
        dispatch(batch, &legs, &metrics, &mgr_tx).await;
        if stop {
            break;
        }
    }

    // Final sweep: everything that reached the sink before shutdown still
    // goes out. The sink drops when this function returns — that drop is
    // what unsubscribes every subscription, so nothing new arrives after
    // this drain by construction (modulo frames already in flight, which
    // the dropped receiver simply discards).
    let drained = sink.drain();
    metrics
        .sink_missed
        .fetch_add(drained.missed, Ordering::Relaxed);
    if !drained.events.is_empty() {
        let batch = drained.events.into_iter().map(Arc::new).collect();
        dispatch(batch, &legs, &metrics, &mgr_tx).await;
    }
}

async fn dispatch(
    batch: Vec<Arc<Event>>,
    legs: &Legs,
    metrics: &PumpMetrics,
    mgr_tx: &mpsc::Sender<ManagerMsg>,
) {
    metrics
        .events
        .fetch_add(batch.len() as u64, Ordering::Relaxed);
    metrics.batches.fetch_add(1, Ordering::Relaxed);
    record_max(&metrics.batch_rows_max, batch.len() as u64);

    // Heartbeat losses → manager, deduped per batch (one loss produces one
    // synthetic error per subscription, but a re-dispatch after partial
    // batches could repeat an id). `try_send`: the manager must never be
    // able to stall the pump — if its queue is full the keep-alive
    // reconcile pass is the backstop for the lost report. Counted only in
    // `manager::handle_lost`, not here: that is the one place a loss is
    // actually acted on (a `try_send` that failed because the manager's
    // queue is full was never handled, so it must not be counted as if it
    // was — the earlier `metrics.heartbeat_losses.fetch_add` right here
    // double-counted every real loss, since both this detection and the
    // manager's handling of the message it triggers ran for the exact same
    // event).
    let mut lost_seen: HashSet<_> = HashSet::new();
    for ev in &batch {
        if matches!(&ev.value, EventValue::Errors(_)) {
            metrics.error_events.fetch_add(1, Ordering::Relaxed);
            if is_heartbeat_loss(ev) && lost_seen.insert(ev.id) {
                let _ = mgr_tx.try_send(ManagerMsg::Lost(ev.id));
            }
        }
    }

    if let Some(cache) = &legs.cache {
        cache.update(&batch);
    }

    // Live tap: every event, in arrival order. `send` failing just means
    // no receiver is currently attached — not an error for a tap.
    if let Some(live) = &legs.live {
        for ev in &batch {
            let _ = live.send(Arc::clone(ev));
        }
    }

    // Conflated tap: latest event per attribute within this batch — a UI
    // frame's worth of "current state" instead of every intermediate value.
    // Walk the batch backwards; the first occurrence seen per key is that
    // attribute's newest event.
    if let Some(conflated) = &legs.conflated {
        let mut seen: HashSet<(&str, &str)> = HashSet::new();
        for ev in batch.iter().rev() {
            if seen.insert((ev.device.as_ref(), ev.attr_name.as_ref())) {
                let _ = conflated.send(Arc::clone(ev));
            }
        }
    }

    if legs.outputs.is_empty() {
        return;
    }
    let shared: Batch = Arc::new(batch);
    for (tx, out_metrics) in &legs.outputs {
        // Deliberate backpressure: a full durable queue stalls the pump
        // (and transitively lets the sink fill and count misses at the
        // ingest edge). `send` only errors if the writer task is gone —
        // count that as the batch's error rather than silently dropping.
        if tx.send(Arc::clone(&shared)).await.is_err() {
            out_metrics.errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}
