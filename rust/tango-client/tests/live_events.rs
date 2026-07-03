//! The C7 live proof (docs/18): a real ZMQ event, subscribed via the
//! admin `ZmqEventSubscriptionChange` rendezvous and delivered through the
//! process-wide consumer actor (`tango-zmq-events::consumer`), drained
//! non-blocking exactly the way an application's scan loop would.
//!
//! Env-gated the same way as `tests/live_ops.rs` — see that file's module
//! doc for why `--test-threads=1` matters for any live test sharing a real
//! `TANGO_HOST` (this file only has one test, so it does not race itself,
//! but running it alongside `live_ops`/`live_sweep` in the same `cargo
//! test` invocation still would):
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 TANGO_LIVE_DEVICE=sys/tg_test/1 \
//!   cargo test -p tango-client --test live_events -- --nocapture --test-threads=1
//! ```

use std::time::Duration;

use tango_client::{Database, DeviceProxy, EventType, EventValue};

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

#[tokio::test]
async fn periodic_event_round_trips_against_a_live_device_via_drain() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C7)"
        );
        return;
    };

    // `subscribe_event` resolves this device's admin device through
    // `TANGO_HOST` env discovery (`admin.rs`'s own module doc), not
    // `TANGO_LIVE_HOST` — same guard `tests/live_ops.rs`'s
    // `admin_poll_and_lock_...`/`logging_...` tests use, for the same
    // reason. Safe to set process-wide here: this file has exactly one
    // test.
    struct TangoHostGuard(Option<String>);
    impl Drop for TangoHostGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
                None => unsafe { std::env::remove_var("TANGO_HOST") },
            }
        }
    }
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
    assert!(stream.last_event_date().is_some());
}
