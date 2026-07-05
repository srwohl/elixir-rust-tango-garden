//! Live proof of the whole pipeline against a real TangoTest: N attributes
//! bulk-subscribed by the manager (plus one hopeless attribute proving
//! retry isolation), events batched by the pump and fanned out to a durable
//! output, both broadcast taps, and the last-value cache — then a graceful
//! shutdown whose final metrics must reconcile exactly (every event the
//! pump dispatched reached the durable output; nothing dropped at the
//! ingest edge).
//!
//! Env-gated the same way as `tango-client/tests/live_events.rs` (see that
//! module doc for the one-test-one-runtime constraint and why
//! `--test-threads=1` matters for a shared live `TANGO_HOST`):
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 TANGO_LIVE_DEVICE=sys/tg_test/1 \
//!   cargo test -p tango-pump --test live_pump -- --nocapture --test-threads=1
//! ```

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tango_client::{AdminOpError, DeviceProxy, Event, EventType, EventValue};
use tango_pump::{BatchOutput, BoxError, PumpBuilder};

fn live_env() -> Option<(String, String)> {
    let addr = std::env::var("TANGO_LIVE_HOST")
        .ok()
        .filter(|s| !s.is_empty())?;
    let device = std::env::var("TANGO_LIVE_DEVICE")
        .ok()
        .filter(|s| !s.is_empty())?;
    Some((addr, device))
}

struct TangoHostGuard(Option<String>);
impl Drop for TangoHostGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
            None => unsafe { std::env::remove_var("TANGO_HOST") },
        }
    }
}

async fn ensure_polled(dev: &DeviceProxy, attr: &str, period_ms: i32) {
    match dev.poll_attribute(attr, period_ms).await {
        Ok(()) => {}
        Err(AdminOpError::Invoke(tango_client::InvokeError::DevFailed(failed)))
            if failed
                .errors
                .iter()
                .any(|e| e.reason == "API_AlreadyPolled") =>
        {
            // A previous run left it polled, possibly at another period —
            // normalize so the event rate is what this test expects.
            dev.update_attribute_poll_period(attr, period_ms)
                .await
                .unwrap_or_else(|e| panic!("update_attribute_poll_period({attr}): {e:?}"));
        }
        Err(e) => panic!("poll_attribute({attr}): {e:?}"),
    }
}

/// Periodic events fire at the attribute's `event_period` *property*
/// (default 1000ms), not the poll period — polling at 100ms still pushes at
/// 1Hz until this is set (found live: the first run of this test saw 61
/// events in 14s instead of ~560). The C++ ingestor's
/// `configure_attribute_events` solves exactly this with
/// `set_attribute_config`; same move here, through the freshly built
/// `DeviceProxy::set_attribute_config` — read config, edit
/// `event_prop.per_event.period`, write back; the server applies it live.
async fn set_event_period(dev: &DeviceProxy, attr: &str, period_ms: u32) {
    let mut cfg = dev
        .get_attribute_config(&[attr])
        .await
        .unwrap_or_else(|e| panic!("get_attribute_config({attr}): {e:?}"))
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no config for {attr}"));
    cfg.event_prop
        .as_mut()
        .unwrap_or_else(|| panic!("{attr} config carries no event_prop at IDL >= 3"))
        .per_event
        .period = period_ms.to_string();
    dev.set_attribute_config(&[cfg])
        .await
        .unwrap_or_else(|e| panic!("set_attribute_config({attr}): {e:?}"));
}

/// The durable leg for this test: counts what reaches `flush`, so the final
/// snapshot can be reconciled against it exactly.
struct Counting {
    rows: Arc<AtomicU64>,
    batches: Arc<AtomicU64>,
}

impl BatchOutput for Counting {
    fn name(&self) -> &str {
        "counting"
    }

    async fn flush(&mut self, batch: &[Arc<Event>]) -> Result<(), BoxError> {
        self.batches.fetch_add(1, Ordering::Relaxed);
        self.rows.fetch_add(batch.len() as u64, Ordering::Relaxed);
        Ok(())
    }
}

const ATTRS: [&str; 4] = [
    "double_scalar",
    "short_scalar",
    "long_scalar",
    "float_scalar",
];
const POLL_PERIOD_MS: i32 = 100;

#[tokio::test]
async fn live_pump_end_to_end() {
    let Some((addr, device_name)) = live_env() else {
        eprintln!("skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer");
        return;
    };

    let previous = std::env::var("TANGO_HOST").ok();
    // SAFETY: restored by `TangoHostGuard`'s `Drop`; single test in this
    // binary, nothing else reads the var concurrently.
    unsafe { std::env::set_var("TANGO_HOST", &addr) };
    let _guard = TangoHostGuard(previous);

    // Pre-flight outside the pipeline: make the attributes actually publish
    // periodic events at a known rate.
    let dev = DeviceProxy::new(&device_name)
        .await
        .unwrap_or_else(|e| panic!("DeviceProxy::new({device_name}): {e:?}"));
    for attr in ATTRS {
        set_event_period(&dev, attr, POLL_PERIOD_MS as u32).await;
        ensure_polled(&dev, attr, POLL_PERIOD_MS).await;
    }

    let rows = Arc::new(AtomicU64::new(0));
    let flushes = Arc::new(AtomicU64::new(0));

    let mut builder = PumpBuilder::new()
        .batch(50, Duration::from_millis(200))
        .sink_capacity(8192)
        .subscribe_concurrency(4)
        .retry_interval(Duration::from_secs(2))
        // Short enough that this test exercises two keep-alive passes live
        // (baseline rendezvous, then compare) — a real deployment uses the
        // 200s default.
        .keepalive_interval(Duration::from_secs(6))
        .live_tap(4096)
        .conflated_tap(1024)
        .last_values()
        .output(Counting {
            rows: Arc::clone(&rows),
            batches: Arc::clone(&flushes),
        });
    for attr in ATTRS {
        builder = builder
            .subscribe(&format!("{device_name}/{attr}"), EventType::Periodic)
            .unwrap();
    }
    // A device that does not exist: must fail, retry forever, and delay
    // nothing else — `PullIngestor`'s skipped-attribute tolerance.
    builder = builder
        .subscribe("sys/tg_test/999/double_scalar", EventType::Periodic)
        .unwrap();

    let pump = builder.start();
    let mut live_feed = pump.live_feed().expect("live tap was attached");
    let mut conflated_feed = pump.conflated_feed().expect("conflated tap was attached");
    let cache = pump.last_values().expect("last-value cache was enabled");

    // ~40 real events/s across 4 attributes. Run long enough to cover two
    // keep-alive passes (6s interval → baseline at ~6s, compare at ~12s),
    // and demand a healthy amount of data flowed.
    let started = Instant::now();
    let run_for = Duration::from_secs(14);
    let mut live_seen = 0u64;
    while started.elapsed() < run_for {
        match tokio::time::timeout(Duration::from_secs(5), live_feed.recv()).await {
            Ok(Ok(_ev)) => live_seen += 1,
            Ok(Err(e)) => panic!("live feed closed/lagged unexpectedly: {e:?}"),
            Err(_) => panic!(
                "no live event within 5s (after {} events, {:?} elapsed)",
                live_seen,
                started.elapsed()
            ),
        }
    }

    // Conflated tap delivers too (latest-per-attribute, so fewer than the
    // live tap, but never silent while events flow).
    let conflated_ev = tokio::time::timeout(Duration::from_secs(3), conflated_feed.recv())
        .await
        .expect("conflated feed silent while events flowed")
        .expect("conflated feed closed");
    assert!(
        ATTRS.contains(&conflated_ev.attr_name.as_ref()),
        "conflated event from an unexpected attribute: {}",
        conflated_ev.attr_name
    );

    // The query leg: every attribute has a current value, and it is a real
    // decoded attribute payload for this device.
    for attr in ATTRS {
        let ev = cache
            .get(&device_name, attr)
            .unwrap_or_else(|| panic!("no last value cached for {attr}"));
        assert_eq!(ev.attr_name.as_ref(), attr);
        assert!(
            matches!(&ev.value, EventValue::Attribute(a) if a.name == attr),
            "cached value for {attr} is not an Attribute event: {:?}",
            ev.value
        );
    }
    assert_eq!(cache.len(), ATTRS.len());

    let snap = pump.metrics();
    assert_eq!(
        snap.active_subscriptions,
        ATTRS.len() as u64,
        "all four real attributes should be live: {snap:#?}"
    );
    assert!(
        snap.subscribe_failures >= 1,
        "the bogus device must have failed at least once: {snap:#?}"
    );
    assert_eq!(
        snap.keepalive_rebuilds, 0,
        "server did not restart, no rebuild should have happened: {snap:#?}"
    );
    assert_eq!(
        snap.heartbeat_losses, 0,
        "heartbeats flowed the whole time: {snap:#?}"
    );
    assert!(
        snap.batches > 0 && snap.events >= 100,
        "expected a healthy event flow after 14s: {snap:#?}"
    );
    assert!(live_seen >= 100, "live tap saw only {live_seen} events");

    // Graceful shutdown, then exact reconciliation: everything the pump
    // dispatched reached the durable output (no flush errors from
    // `Counting`), and nothing was dropped at the ingest edge.
    let final_snap = pump.shutdown().await;
    let output_rows = rows.load(Ordering::Relaxed);
    assert_eq!(
        final_snap.events, output_rows,
        "durable output must have received exactly what the pump dispatched: {final_snap:#?}"
    );
    assert_eq!(
        final_snap.sink_missed, 0,
        "nothing should have been dropped at the ingest edge: {final_snap:#?}"
    );
    assert_eq!(final_snap.outputs.len(), 1);
    assert_eq!(final_snap.outputs[0].rows, output_rows);
    assert_eq!(final_snap.outputs[0].errors, 0);
    assert_eq!(
        final_snap.outputs[0].batches,
        flushes.load(Ordering::Relaxed)
    );

    eprintln!(
        "live_pump_end_to_end: {} events in {} batches (max {} rows), {} live-tap deliveries, \
         flush avg {}us max {}us",
        final_snap.events,
        final_snap.batches,
        final_snap.batch_rows_max,
        live_seen,
        final_snap.outputs[0].flush_us_avg,
        final_snap.outputs[0].flush_us_max,
    );
}
