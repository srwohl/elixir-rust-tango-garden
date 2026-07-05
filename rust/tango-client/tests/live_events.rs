//! The C7/C8 live proofs (docs/18): real ZMQ events, subscribed via the
//! admin `ZmqEventSubscriptionChange` rendezvous and delivered through the
//! process-wide consumer actor (`tango-zmq-events::consumer`), drained
//! non-blocking exactly the way an application's scan loop would — first
//! through one dedicated `EventStream` (C7), then through one `EventSink`
//! shared by several subscriptions (C8's large-array case), then through a
//! *stateless* `EventStream` that starts out unreachable and recovers on its
//! own (C8 item 3, closing out C8).
//!
//! All three proofs run inside a single `#[tokio::test]`, not three: the
//! process-wide consumer actor (docs/18 decision 6) is `tokio::spawn`ed the
//! first time anything in this process subscribes, but each `#[tokio::test]`
//! function gets its *own* fresh `tokio` runtime that is torn down (aborting
//! everything spawned on it) when that test function returns. A second test
//! function reusing the same process-global registry would find a
//! `ConsumerHandle` whose actor task died with the first test's runtime —
//! `ConsumerError::ActorGone` on the very first subscribe. One test, one
//! runtime, one live actor for all three proofs sidesteps this outright; it
//! is a test-harness constraint, not a production one (a real process has
//! exactly one runtime for its whole lifetime).
//!
//! Env-gated the same way as `tests/live_ops.rs` — see that file's module
//! doc for why `--test-threads=1` matters for any live test sharing a real
//! `TANGO_HOST`:
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 TANGO_LIVE_DEVICE=sys/tg_test/1 \
//!   cargo test -p tango-client --test live_events -- --nocapture --test-threads=1
//! ```

use std::collections::HashSet;
use std::time::{Duration, Instant};

use tango_client::{AdminOpError, Database, DeviceProxy, EventSink, EventType, EventValue};

fn live_env() -> Option<(String, u16, String)> {
    let addr = std::env::var("TANGO_LIVE_HOST")
        .ok()
        .filter(|s| !s.is_empty())?;
    let device = std::env::var("TANGO_LIVE_DEVICE")
        .ok()
        .filter(|s| !s.is_empty())?;
    let (host, port) = addr
        .split_once(':')
        .unwrap_or_else(|| panic!("TANGO_LIVE_HOST must be host:port, got {addr:?}"));
    Some((
        host.to_string(),
        port.parse()
            .unwrap_or_else(|_| panic!("bad port in TANGO_LIVE_HOST: {addr:?}")),
        device,
    ))
}

/// `subscribe_event`/`subscribe_event_into` resolve a device's admin device
/// through `TANGO_HOST` env discovery (`admin.rs`'s own module doc), not
/// `TANGO_LIVE_HOST` — same guard `tests/live_ops.rs`'s
/// `admin_poll_and_lock_...`/`logging_...` tests use, for the same reason.
/// Safe to set process-wide: this file has exactly one test (see the module
/// doc for why).
struct TangoHostGuard(Option<String>);
impl Drop for TangoHostGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
            None => unsafe { std::env::remove_var("TANGO_HOST") },
        }
    }
}

/// Start polling `attr` if it is not already (periodic events require an
/// attribute to be polled — `API_AttributePollingNotStarted` otherwise);
/// tolerates `API_AlreadyPolled` for a `double_scalar` a previous test run
/// already left polled on a shared TangoTest instance.
async fn ensure_polled(dev: &DeviceProxy, attr: &str, period_ms: i32) {
    match dev.poll_attribute(attr, period_ms).await {
        Ok(()) => {}
        Err(AdminOpError::Invoke(tango_client::InvokeError::DevFailed(failed)))
            if failed
                .errors
                .iter()
                .any(|e| e.reason == "API_AlreadyPolled") => {}
        Err(e) => panic!("poll_attribute({attr}): {e:?}"),
    }
}

#[tokio::test]
async fn live_events_stream_and_sink_proofs() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C7/C8)"
        );
        return;
    };

    let previous = std::env::var("TANGO_HOST").ok();
    // SAFETY: restored by `TangoHostGuard`'s `Drop` before this test returns.
    unsafe { std::env::set_var("TANGO_HOST", format!("{db_host}:{db_port}")) };
    let _guard = TangoHostGuard(previous);

    let db = Database::from_corbaloc(&db_host, db_port)
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));
    let ior = db
        .import_device(&device_name)
        .await
        .unwrap_or_else(|e| panic!("import_device({device_name}): {e:?}"));
    let dev = DeviceProxy::from_ior_str(&ior).unwrap_or_else(|e| panic!("parse IOR: {e:?}"));

    stream_path(&dev, &device_name).await;
    sink_path(&dev).await;
    next_batch_path(&dev).await;
    stateless_path(&dev).await;
}

/// C7: one dedicated `EventStream`, drained non-blocking.
async fn stream_path(dev: &DeviceProxy, device_name: &str) {
    ensure_polled(dev, "double_scalar", 1000).await;

    // `Periodic`, not `Change`: cppTango change events require
    // `abs_change`/`rel_change` attribute properties to be configured
    // (`API_EventPropertiesNotSet` otherwise), which TangoTest's
    // `double_scalar` does not set. Periodic events have no such
    // precondition — they push unconditionally at the polling/event period.
    let mut stream = dev
        .subscribe_event("double_scalar", EventType::Periodic, 16)
        .await
        .unwrap_or_else(|e| panic!("subscribe_event: {e:?}"));

    // Poll `drain()` for a few seconds — the way a scan-loop application
    // would — rather than awaiting `next()` or guessing the server's poll
    // period with a fixed sleep.
    let mut seen = Vec::new();
    for _ in 0..50 {
        let drained = stream.drain();
        seen.extend(drained.events);
        if !seen.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(
        !seen.is_empty(),
        "expected at least one double_scalar periodic event within 5s"
    );
    match &seen[0].value {
        EventValue::Attribute(attr) => {
            assert_eq!(attr.name, "double_scalar");
        }
        other => panic!("expected an Attribute event, got {other:?}"),
    }
    assert_eq!(seen[0].device.to_lowercase(), device_name.to_lowercase());
    assert_eq!(seen[0].attr_name.as_ref(), "double_scalar");
    assert!(stream.last_event_date().is_some());
}

/// C8's exit criterion: N attributes subscribed into one [`EventSink`],
/// drained by a single scan loop instead of N — the large-array shape
/// docs/18 §5 describes, proven against real TangoTest periodic events
/// rather than a synthetic actor test (which `tango-zmq-events::consumer`'s
/// own unit tests already cover: `subscribe_into_shares_one_channel_
/// across_two_topics`).
async fn sink_path(dev: &DeviceProxy) {
    let attrs = ["double_scalar", "short_scalar", "long_scalar"];
    for attr in attrs {
        ensure_polled(dev, attr, 1000).await;
    }

    let mut sink = EventSink::with_capacity(1024);
    let handle = sink.handle();
    let mut ids = HashSet::new();
    for attr in attrs {
        let id = dev
            .subscribe_event_into(attr, EventType::Periodic, &handle)
            .await
            .unwrap_or_else(|e| panic!("subscribe_event_into({attr}): {e:?}"));
        ids.insert(id);
    }
    assert_eq!(ids.len(), attrs.len(), "each subscription got its own id");

    // One scan loop, N subscriptions: poll the merged sink until every
    // attribute has produced at least one event, the way an application
    // watching hundreds of attributes would drain once per tick rather than
    // once per attribute.
    let mut seen_attrs: HashSet<String> = HashSet::new();
    for _ in 0..50 {
        let drained = sink.drain();
        for ev in drained.events {
            assert!(
                ids.contains(&ev.id),
                "event id {:?} did not come from one of this test's subscriptions",
                ev.id
            );
            match &ev.value {
                EventValue::Attribute(attr) => {
                    assert_eq!(attr.name.as_str(), ev.attr_name.as_ref());
                    seen_attrs.insert(ev.attr_name.to_string());
                }
                other => panic!("expected an Attribute event, got {other:?}"),
            }
        }
        if seen_attrs.len() == attrs.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_eq!(
        seen_attrs,
        attrs.iter().map(|s| s.to_string()).collect(),
        "expected a periodic event from every subscribed attribute within 5s"
    );
}

/// `next_batch`'s two stopping conditions, each proven against real
/// periodic events rather than assumed from the batching logic alone: a row
/// cap that fires before the age ceiling (`double_scalar`, still subscribed
/// and polled at 1000ms from `stream_path`), and an age cap that fires
/// before the row cap could ever be reached — on both `EventStream` and
/// `EventSink`, since the two implementations don't share code.
async fn next_batch_path(dev: &DeviceProxy) {
    let mut stream = dev
        .subscribe_event("double_scalar", EventType::Periodic, 16)
        .await
        .unwrap_or_else(|e| panic!("subscribe_event: {e:?}"));

    // Row cap: events arrive every ~1s, so 2 of them land well inside a 10s
    // ceiling — proving the batch stopped because it hit `max_rows`, not
    // because it waited out `max_age`.
    let start = Instant::now();
    let batch = stream.next_batch(2, Duration::from_secs(10)).await;
    let elapsed = start.elapsed();
    assert_eq!(
        batch.events.len(),
        2,
        "expected the batch to stop at max_rows"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "row cap should have fired well before the 10s age ceiling, took {elapsed:?}"
    );

    // Age cap: ask for far more rows than could ever arrive in the window,
    // so the batch must stop because `max_age` elapsed instead.
    let start = Instant::now();
    let batch = stream.next_batch(1000, Duration::from_millis(1500)).await;
    let elapsed = start.elapsed();
    assert!(
        !batch.events.is_empty(),
        "expected at least one double_scalar event"
    );
    assert!(
        batch.events.len() < 1000,
        "age cap should have fired long before 1000 rows could ever arrive"
    );
    assert!(
        elapsed >= Duration::from_millis(1400) && elapsed < Duration::from_secs(5),
        "expected the batch to stop close to the 1.5s age ceiling, took {elapsed:?}"
    );
    for ev in &batch.events {
        match &ev.value {
            EventValue::Attribute(attr) => assert_eq!(attr.name, "double_scalar"),
            other => panic!("expected an Attribute event, got {other:?}"),
        }
    }

    // Same age-cap proof, merged-sink shape: `short_scalar` is already
    // polled at 1000ms from `sink_path`.
    let mut sink = EventSink::with_capacity(1024);
    dev.subscribe_event_into("short_scalar", EventType::Periodic, &sink.handle())
        .await
        .unwrap_or_else(|e| panic!("subscribe_event_into(short_scalar): {e:?}"));

    let start = Instant::now();
    let batch = sink.next_batch(1000, Duration::from_millis(1500)).await;
    let elapsed = start.elapsed();
    assert!(
        !batch.events.is_empty(),
        "expected at least one short_scalar event"
    );
    assert!(
        elapsed >= Duration::from_millis(1400) && elapsed < Duration::from_secs(5),
        "expected the sink batch to stop close to the 1.5s age ceiling, took {elapsed:?}"
    );
}

/// C8 item 3, closing out C8: `subscribe_event_stateless` on an attribute
/// that is *not currently reachable* (not polled — periodic events fault
/// `API_AttributePollingNotStarted` the same way `ensure_polled`'s own
/// tolerated-error path documents) still returns a stream immediately and
/// delivers a synthetic pending error instead of the call itself failing.
/// Once the attribute becomes polled, the background supervisor's next
/// retry finds it reachable and the same stream starts delivering real
/// events — proving the retry-then-recover half of stateless subscription,
/// not just the immediate-success half `stream_path`/`sink_path` already
/// cover for the eager `subscribe_event`.
async fn stateless_path(dev: &DeviceProxy) {
    let attr = "float_scalar";
    // Make sure it starts out unpolled, tolerating "wasn't polled anyway".
    match dev.stop_poll_attribute(attr).await {
        Ok(()) => {}
        Err(AdminOpError::Invoke(tango_client::InvokeError::DevFailed(failed)))
            if failed
                .errors
                .iter()
                .any(|e| e.reason == "API_PollObjNotFound") => {}
        Err(e) => panic!("stop_poll_attribute({attr}): {e:?}"),
    }

    let mut stream = dev
        .subscribe_event_stateless(attr, EventType::Periodic, 16)
        .await;
    let id_before = stream.id();

    // Drain until the synthetic pending error shows up — proves the call
    // above returned a stream immediately despite the attribute being
    // unreachable, rather than erroring the way `subscribe_event` would.
    let mut saw_pending = false;
    for _ in 0..50 {
        let drained = stream.drain();
        if drained
            .events
            .iter()
            .any(|ev| matches!(&ev.value, EventValue::Errors(_)))
        {
            saw_pending = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        saw_pending,
        "expected a synthetic pending error before float_scalar was pollable"
    );

    // Now make it reachable — the supervisor's next retry (every 5s) should
    // find it polled and start forwarding real events through this same
    // stream, no re-subscribe call from the caller.
    ensure_polled(dev, attr, 1000).await;

    let mut seen = Vec::new();
    for _ in 0..100 {
        let drained = stream.drain();
        seen.extend(
            drained
                .events
                .into_iter()
                .filter(|ev| matches!(&ev.value, EventValue::Attribute(_))),
        );
        if !seen.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        !seen.is_empty(),
        "expected the stateless stream to recover and deliver a real event within ~20s"
    );
    match &seen[0].value {
        EventValue::Attribute(a) => assert_eq!(a.name, attr),
        other => panic!("expected an Attribute event, got {other:?}"),
    }
    assert_eq!(
        stream.id(),
        id_before,
        "the public SubscriptionId stays stable across the internal resubscribe"
    );
}
