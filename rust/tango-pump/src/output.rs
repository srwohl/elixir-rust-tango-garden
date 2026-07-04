//! The durable leg: a [`BatchOutput`] is anything that can persist a batch
//! of events (a Timescale/Postgres writer, a Kafka producer, a Parquet
//! spooler). Each output runs in its own task fed by its own **bounded**
//! channel of whole batches — the pump `send().await`s into it, so a slow
//! output stalls the pump, the sink fills, and the consumer actor's
//! `try_send` starts counting misses at the ingest edge: bounded memory,
//! loss counted at exactly one place, instead of `PullIngestor`'s
//! grow-forever queue (crate doc, rule 2).

use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

use tango_client::Event;

use crate::metrics::{record_max, OutputMetrics};

/// What flows to every durable output: one pump batch, shared (never
/// copied) between however many outputs are attached.
pub type Batch = Arc<Vec<Arc<Event>>>;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// One durable destination for pumped batches. `flush` failing drops that
/// batch (counted in [`crate::OutputSnapshot::errors`], logged) — the
/// `PullIngestor::writer_loop` policy; an output that wants retry/spill
/// semantics implements them inside `flush`, where it alone knows what is
/// safe to repeat.
pub trait BatchOutput: Send + 'static {
    /// Names this output in metrics and log lines.
    fn name(&self) -> &str;

    fn flush(&mut self, batch: &[Arc<Event>]) -> impl Future<Output = Result<(), BoxError>> + Send;
}

/// The writer task wrapping one [`BatchOutput`]: recv → flush → account,
/// until the pump drops the sending half (shutdown), at which point every
/// batch still queued in the bounded channel is flushed before exiting —
/// the same final-drain guarantee `PullIngestor`'s writer thread gives.
pub(crate) async fn run_output<O: BatchOutput>(
    mut output: O,
    mut rx: mpsc::Receiver<Batch>,
    metrics: Arc<OutputMetrics>,
) {
    while let Some(batch) = rx.recv().await {
        let start = Instant::now();
        match output.flush(&batch).await {
            Ok(()) => {
                metrics.batches.fetch_add(1, Ordering::Relaxed);
                metrics
                    .rows
                    .fetch_add(batch.len() as u64, Ordering::Relaxed);
            }
            Err(e) => {
                metrics.errors.fetch_add(1, Ordering::Relaxed);
                eprintln!(
                    "tango-pump: output {} failed to flush {} events: {e}",
                    metrics.name,
                    batch.len()
                );
            }
        }
        let elapsed_us = start.elapsed().as_micros() as u64;
        metrics
            .flush_us_total
            .fetch_add(elapsed_us, Ordering::Relaxed);
        record_max(&metrics.flush_us_max, elapsed_us);
    }
}
