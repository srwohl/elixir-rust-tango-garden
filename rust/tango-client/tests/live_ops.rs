//! The C2 live proof (docs/18): `ping`/`state`/`status`/`info`/`command_inout`
//! against a real cppTango device server, not just the Database.
//!
//! Env-gated on `TANGO_LIVE_HOST` (the Database's `host:port`) and
//! `TANGO_LIVE_DEVICE` (a device name registered in that Database, e.g.
//! TangoTest's `sys/tg_test/1`); skipped by default:
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 TANGO_LIVE_DEVICE=sys/tg_test/1 \
//!   cargo test -p tango-client --test live_ops -- --nocapture
//! ```
//!
//! Device-name resolution (`DeviceProxy::new_by_name`, docs/18 C3) is not
//! built yet, so this resolves the device by hand exactly the way C3 will:
//! ask the Database for `DbImportDevice`, an ordinary `command_inout`, then
//! parse the returned IOR — itself a second live proof of `command_inout`
//! decoding a real structured `Any` (`DevVarLongStringArray`), alongside the
//! target device's own scalar replies below (docs/18a: those needed
//! `TangoAny` decode to accept bare primitive TypeCodes, since the target
//! device's `DevLong`-shaped answers arrive that way).

use tango_client::DeviceProxy;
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

    let db = DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:{db_host}:{db_port}/database"))
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));

    let reply = db
        .command_inout("DbImportDevice", TangoAny::DevString(device_name.clone()))
        .await
        .unwrap_or_else(|e| panic!("DbImportDevice({device_name}): {e:?}"));
    let TangoAny::DevVarLongStringArray(v) = reply else {
        panic!("DbImportDevice reply should be a DevVarLongStringArray, got {reply:?}");
    };
    let ior = &v.svalue[1];

    let dev = DeviceProxy::from_ior_str(ior).unwrap_or_else(|e| panic!("parse IOR: {e:?}"));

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
