//! The C2 live proof (docs/18): `ping`/`state`/`status`/`info`/`command_inout`
//! against a real cppTango device server, not just the Database.
//!
//! Env-gated on `TANGO_LIVE_HOST` (the Database's `host:port`) and
//! `TANGO_LIVE_DEVICE` (a device name registered in that Database, e.g.
//! TangoTest's `sys/tg_test/1`); skipped by default:
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 TANGO_LIVE_DEVICE=sys/tg_test/1 \
//!   cargo test -p tango-client --test live_ops -- --nocapture --test-threads=1
//! ```
//!
//! **`--test-threads=1` is required for live runs**, not just tidy output:
//! each `#[tokio::test]` gets its own private tokio runtime, but
//! `tango-client`'s connection registry (docs/18 decision 3) is a
//! process-global `OnceLock` keyed by endpoint. Every test here hits the
//! same `TANGO_LIVE_HOST` endpoint, so they'd share one connection actor
//! across runtimes — and when one test's runtime is torn down at the end of
//! its function, any task it spawned (including a shared actor another
//! still-running test's handle points at) is aborted with it, surfacing as
//! `InvokeError::Connection(ActorGone)` in whichever other test's request was
//! still in flight. Observed for real, not theoretical: this is exactly the
//! collision docs/18's "Registry vs. tests" risk note flagged as something
//! to revisit only once it actually happened — it now has. Unit tests don't
//! hit this (each spins up its own throwaway `TcpListener`, so no two tests
//! share an endpoint); it's specific to multiple live tests sharing one real
//! `TANGO_HOST`.
//!
//! Also exercises `Database::import_device` (docs/18 C3) — a second live
//! proof of `command_inout` decoding a real structured `Any`
//! (`DevVarLongStringArray`), alongside the target device's own scalar
//! replies below (docs/18a: those needed `TangoAny` decode to accept bare
//! primitive TypeCodes, since the target device's `DevLong`-shaped answers
//! arrive that way).

use tango_client::{Database, DeviceProxy};
use tango_types::generated::TangoAny;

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
async fn ops_round_trip_against_a_live_device() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C2)"
        );
        return;
    };

    let db = Database::from_corbaloc(&db_host, db_port)
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));
    let ior = db
        .import_device(&device_name)
        .await
        .unwrap_or_else(|e| panic!("import_device({device_name}): {e:?}"));

    let dev = DeviceProxy::from_ior_str(&ior).unwrap_or_else(|e| panic!("parse IOR: {e:?}"));

    dev.ping().await.unwrap_or_else(|e| panic!("ping: {e:?}"));
    dev.state().await.unwrap_or_else(|e| panic!("state: {e:?}"));
    let status = dev
        .status()
        .await
        .unwrap_or_else(|e| panic!("status: {e:?}"));
    assert!(!status.is_empty(), "status should be a non-empty string");
    dev.info().await.unwrap_or_else(|e| panic!("info: {e:?}"));

    // A round trip through a bare-primitive-TypeCode reply (docs/18a):
    // TangoTest's DevLong command echoes its argument.
    let echoed = dev
        .command_inout("DevLong", TangoAny::DevLong(12345))
        .await
        .unwrap_or_else(|e| panic!("command_inout(DevLong): {e:?}"));
    assert_eq!(echoed, TangoAny::DevLong(12345));
}

/// The C3 exit criterion itself: `DeviceProxy::new(name)` resolving through
/// `TANGO_HOST` end to end, no hand-rolled `Database`/IOR plumbing.
#[tokio::test]
async fn new_resolves_a_device_name_through_tango_host() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C3)"
        );
        return;
    };

    // This test is the one place in the suite that needs `TANGO_HOST` itself
    // set (every other live test builds a `Database`/`DeviceProxy` directly
    // from `TANGO_LIVE_HOST`, bypassing env-based discovery). No other test
    // in this crate reads or writes `TANGO_HOST`, so this does not race.
    let previous = std::env::var("TANGO_HOST").ok();
    // SAFETY: restored below before this test returns.
    unsafe { std::env::set_var("TANGO_HOST", format!("{db_host}:{db_port}")) };

    let result = DeviceProxy::new(&device_name).await;

    match previous {
        Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
        None => unsafe { std::env::remove_var("TANGO_HOST") },
    }

    let dev = result.unwrap_or_else(|e| panic!("DeviceProxy::new({device_name}): {e:?}"));
    dev.ping().await.unwrap_or_else(|e| panic!("ping: {e:?}"));
}

/// Live proof of the Database property reads (docs/18 C3 follow-up):
/// specifically the `n_values == 0` dummy-placeholder decode
/// (`db::parse_property_blocks`), which is only trustworthy once checked
/// against a real Database and not just the wire shape `Tango.Db.Codec`
/// already proved in Elixir.
#[tokio::test]
async fn get_device_property_round_trips_against_a_live_database() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C3 db)"
        );
        return;
    };

    let db = Database::from_corbaloc(&db_host, db_port)
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));

    // A name almost certainly unset on a shared TangoTest instance: proves
    // the zero-count-with-a-dummy-value wire quirk decodes to "absent", not
    // a decode error or a spurious empty-string value.
    let props = db
        .get_device_property(&device_name, &["test_prop_not_set"])
        .await
        .unwrap_or_else(|e| panic!("get_device_property: {e:?}"));
    assert_eq!(props.device, device_name);
    assert!(
        !props.properties.contains_key("test_prop_not_set"),
        "an unset property must be absent, not present with an empty/dummy value"
    );

    let attr_props = db
        .get_device_attribute_property(&device_name, &["double_scalar"])
        .await
        .unwrap_or_else(|e| panic!("get_device_attribute_property: {e:?}"));
    assert_eq!(attr_props.device, device_name);
    eprintln!("live device_attribute_property for double_scalar: {attr_props:?}");
}

/// Live proof of the class-property no-dummy asymmetry (docs/18 C3 follow-up,
/// found by cross-referencing cppTango's own client source rather than
/// assuming symmetry with device properties): `DbGetClassProperty`'s unset
/// properties carry no dummy value, unlike every other property read here.
/// Two consecutive unset properties in one reply is the case that would
/// silently misalign if that were wrong (the second property's name/count
/// would be read from where a dummy value would have been).
#[tokio::test]
async fn get_class_property_round_trips_against_a_live_database_with_no_dummy() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C3 db)"
        );
        return;
    };

    let db = Database::from_corbaloc(&db_host, db_port)
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));
    let ior = db
        .import_device(&device_name)
        .await
        .unwrap_or_else(|e| panic!("import_device({device_name}): {e:?}"));
    let dev = DeviceProxy::from_ior_str(&ior).unwrap_or_else(|e| panic!("parse IOR: {e:?}"));
    let class = dev
        .info()
        .await
        .unwrap_or_else(|e| panic!("info: {e:?}"))
        .dev_class;

    let props = db
        .get_class_property(&class, &["test_prop_one", "test_prop_two"])
        .await
        .unwrap_or_else(|e| panic!("get_class_property: {e:?}"));
    assert_eq!(props.class, class);
    assert!(
        !props.properties.contains_key("test_prop_one"),
        "an unset class property must be absent"
    );
    assert!(
        !props.properties.contains_key("test_prop_two"),
        "a second consecutive unset class property must decode cleanly too \
         (this is exactly what misaligns if the no-dummy assumption is wrong)"
    );
}
