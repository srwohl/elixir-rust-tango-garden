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

use tango_client::{Database, DeviceProxy, Group};
use tango_types::generated::{
    AttrValUnion, DevPipeBlob, DevPipeData, DevPipeDataElt, TangoAny, TimeVal,
};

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

    // This test needs `TANGO_HOST` itself set (most live tests build a
    // `Database`/`DeviceProxy` directly from `TANGO_LIVE_HOST`, bypassing
    // env-based discovery). `group_fans_out_against_a_live_device` below
    // also mutates `TANGO_HOST` — safe because both save/restore it and the
    // suite already requires `--test-threads=1` (see the module doc), so
    // these two never run concurrently.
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

/// Live proof of `Database::find_devices` (docs/18 post-C9, the `Group`
/// wildcard-lookup gap): a `*`-wildcard built from the real target device's
/// own name must match it. This is the exact query cppTango's
/// `Group::add(pattern)` resolves through (`DbGetDeviceWideList`).
#[tokio::test]
async fn find_devices_matches_a_live_device_by_wildcard() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 db)"
        );
        return;
    };

    let db = Database::from_corbaloc(&db_host, db_port)
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));

    let (domain_family, _member) = device_name
        .rsplit_once('/')
        .unwrap_or_else(|| panic!("device name {device_name:?} has no domain/family/member shape"));
    let filter = format!("{domain_family}/*");

    let names = db
        .find_devices(&filter)
        .await
        .unwrap_or_else(|e| panic!("find_devices({filter}): {e:?}"));
    assert!(
        names.iter().any(|n| n.eq_ignore_ascii_case(&device_name)),
        "expected {device_name} among {names:?} for filter {filter}"
    );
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

/// The C4 pipe live proof (docs/18): TangoTest exposes two real pipes —
/// `string_long_short_ro` (read-only, three fixed-shape elements) and
/// `generic_blob_rw` (write-then-read, whatever shape the client last wrote)
/// — against a peer that actually implements `read_pipe_5`/`write_pipe_5`,
/// not just a fixture. This is also the first live exercise of the
/// `recursive_ref` codegen fix: `DevPipeData`'s `data_blob.blob_data` is a
/// `Vec<DevPipeDataElt>`, and `DevPipeDataElt` embeds itself the same way for
/// nested blobs.
#[tokio::test]
async fn pipes_round_trip_against_a_live_device() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C4)"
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

    let configs = dev
        .get_pipe_config(&["string_long_short_ro", "generic_blob_rw"])
        .await
        .unwrap_or_else(|e| panic!("get_pipe_config: {e:?}"));
    let names: Vec<&str> = configs.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"string_long_short_ro"));
    assert!(names.contains(&"generic_blob_rw"));

    // Read-only pipe: TangoTest::read_string_long_short_ro always answers
    // three data elements named FirstDE/SecondDE/ThirdDE (string, long,
    // short) — a shape proof, not a values proof (the underlying scalars are
    // server-internal state this test does not own).
    let ro = dev
        .read_pipe("string_long_short_ro")
        .await
        .unwrap_or_else(|e| panic!("read_pipe(string_long_short_ro): {e:?}"));
    let elt_names: Vec<&str> = ro
        .data_blob
        .blob_data
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(elt_names, vec!["FirstDE", "SecondDE", "ThirdDE"]);
    assert!(matches!(
        ro.data_blob.blob_data[0].value,
        AttrValUnion::ATT_STRING(_)
    ));
    assert!(matches!(
        ro.data_blob.blob_data[1].value,
        AttrValUnion::ATT_LONG(_)
    ));
    assert!(matches!(
        ro.data_blob.blob_data[2].value,
        AttrValUnion::ATT_SHORT(_)
    ));

    // Read-write pipe: write_generic_blob_rw stores the blob verbatim and
    // read_generic_blob_rw echoes it back element-for-element — the
    // recursive DevPipeDataElt type actually round-tripping over the wire,
    // not just decoding a canned fixture.
    let written = DevPipeData {
        name: "generic_blob_rw".to_string(),
        time: TimeVal {
            tv_sec: 0,
            tv_usec: 0,
            tv_nsec: 0,
        },
        data_blob: DevPipeBlob {
            name: "generic_blob_rw".to_string(),
            blob_data: vec![DevPipeDataElt {
                name: "rust_pipe_elt".to_string(),
                value: AttrValUnion::ATT_LONG(vec![424_242]),
                inner_blob: Vec::new(),
                inner_blob_name: String::new(),
            }],
        },
    };
    dev.write_pipe(&written)
        .await
        .unwrap_or_else(|e| panic!("write_pipe(generic_blob_rw): {e:?}"));

    let read_back = dev
        .read_pipe("generic_blob_rw")
        .await
        .unwrap_or_else(|e| panic!("read_pipe(generic_blob_rw): {e:?}"));
    assert_eq!(read_back.data_blob.blob_data.len(), 1);
    assert_eq!(read_back.data_blob.blob_data[0].name, "rust_pipe_elt");
    assert_eq!(
        read_back.data_blob.blob_data[0].value,
        AttrValUnion::ATT_LONG(vec![424_242])
    );

    // write_read_pipe_5 in one round trip, a different value so this can't
    // pass by accident on the previous write's leftover state.
    let written2 = DevPipeData {
        data_blob: DevPipeBlob {
            blob_data: vec![DevPipeDataElt {
                name: "rust_pipe_elt_2".to_string(),
                value: AttrValUnion::ATT_LONG(vec![7]),
                ..written.data_blob.blob_data[0].clone()
            }],
            ..written.data_blob.clone()
        },
        ..written.clone()
    };
    let echoed = dev
        .write_read_pipe(&written2)
        .await
        .unwrap_or_else(|e| panic!("write_read_pipe(generic_blob_rw): {e:?}"));
    assert_eq!(echoed.data_blob.blob_data[0].name, "rust_pipe_elt_2");
    assert_eq!(
        echoed.data_blob.blob_data[0].value,
        AttrValUnion::ATT_LONG(vec![7])
    );
}

/// The C5 admin/poll/lock live proof (docs/18): every op in
/// `admin.rs`/`ops/polling.rs`/`ops/locking.rs` chained end to end against a
/// real device — `adm_name` resolution, connecting to the resolved admin
/// device through the Database exactly like any named `DeviceProxy`, and
/// `command_inout` on it actually reaching `DServer`'s polling/locking
/// commands (not a fixture).
///
/// This TangoTest instance is shared with other live consumers (an hdbpp
/// archiving pipeline, a Jive session — see `live_sweep.rs`'s module doc), so
/// both halves clean up immediately after asserting: `poll_command` only if
/// nothing else already polls the chosen command (skips gracefully on
/// `API_AlreadyPolled` rather than fighting over someone else's polling),
/// and `lock` uses cppTango's `MIN_LOCK_VALIDITY` (2s) plus an explicit
/// `unlock` right after, so the window where this device is exclusively
/// locked is as short as this test can make it.
///
/// `lock`/`unlock(force: false)` needed a real fix to get here (docs/18b):
/// the admin device's `LockDevice` command faulted with `API_ClientTooOld`
/// because `ops/command.rs`'s `command_inout` was sending the base
/// `Device::command_inout` unconditionally. Every admin command
/// (`AddObjPolling`, `LockDevice`, ...) is dispatched *through*
/// `command_inout`, not as its own IDL op, and cppTango's server sets its
/// per-request client-identification flag (`client_addr::client_ident`) only
/// while decoding `command_inout_4`'s trailing `ClntIdent` argument — a real
/// cppTango client always sends `command_inout_4` (or `_2`, or base,
/// version-gated) for literally every command, per `Connection::command_inout`
/// in `devapi_base.cpp`. This client now does too (`command.rs`'s version
/// ladder), which is what makes the identification available *within the
/// same request* that ultimately runs `DServer::lock_device`. (A tempting
/// but wrong first fix was making `DeviceProxy` cache its connection across
/// calls, on the theory that identification was connection-scoped — it
/// isn't: the server resets it before every request, ruling that out. The
/// connection-caching change stayed anyway since it independently matches
/// cppTango's own model and docs/18 decision 7's stated intent, but it was
/// not what unblocked this test.)
#[tokio::test]
async fn admin_poll_and_lock_round_trip_against_a_live_device() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C5)"
        );
        return;
    };

    // `DeviceProxy::admin()` resolves the admin device through `TANGO_HOST`
    // env discovery exactly like `DeviceProxy::new(name)` (admin.rs's own
    // module doc) — there is no `TANGO_LIVE_HOST`-only path for it, unlike
    // every other live test here that builds a `Database` directly. Safe to
    // set process-wide for this test's duration: live tests already require
    // `--test-threads=1` (module doc above), so no other test runs
    // concurrently and reads a half-set value; the guard restores on drop
    // even if an assertion below panics.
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

    // adm_name + admin(): resolves and connects to the real dserver admin
    // device (e.g. `dserver/TangoTest/test`), not a fixture.
    let adm_name = dev
        .adm_name()
        .await
        .unwrap_or_else(|e| panic!("adm_name: {e:?}"));
    assert!(
        adm_name.starts_with("dserver/"),
        "admin device name should be dserver/<exec>/<inst>, got {adm_name:?}"
    );
    dev.admin()
        .await
        .unwrap_or_else(|e| panic!("admin(): {e:?}"));

    // --- polling: AddObjPolling / DevPollStatus / RemObjPolling ---
    // `State` takes no argument (unlike TangoTest's `DevBoolean`-style echo
    // commands, which need one and so cannot be polled — a command with an
    // input argument has nothing for the poller to invoke it with). cppTango
    // special-cases `State`/`Status` to poll as attributes server-side (see
    // the module doc's `dserverpoll.cpp` note); still sent with `kind =
    // "command"` here, matching what a real client always sends.
    const PROBE_CMD: &str = "State";
    match dev.poll_command(PROBE_CMD, 3000).await {
        Ok(()) => {
            let status = dev
                .polling_status()
                .await
                .unwrap_or_else(|e| panic!("polling_status: {e:?}"));
            assert!(
                status
                    .iter()
                    .any(|line| line.to_lowercase().contains(&PROBE_CMD.to_lowercase())),
                "polling_status should list the command we just added: {status:?}"
            );
            // `update_command_poll_period` (`UpdObjPollingPeriod`) needs the
            // command already polled — exactly the state this branch is in.
            dev.update_command_poll_period(PROBE_CMD, 3500)
                .await
                .unwrap_or_else(|e| panic!("update_command_poll_period: {e:?}"));
            dev.stop_poll_command(PROBE_CMD)
                .await
                .unwrap_or_else(|e| panic!("stop_poll_command: {e:?}"));
        }
        Err(tango_client::AdminOpError::Invoke(tango_client::InvokeError::DevFailed(f)))
            if f.errors.iter().any(|e| e.reason == "API_AlreadyPolled") =>
        {
            eprintln!("skip poll_command assertions: {PROBE_CMD} is already polled by another live consumer");
        }
        Err(e) => panic!("poll_command({PROBE_CMD}): {e:?}"),
    }

    // Same shape, the attribute half (`poll_attribute`/
    // `update_attribute_poll_period`/`stop_poll_attribute` — untested until
    // now, only `poll_command`/`stop_poll_command` had live coverage).
    const PROBE_ATTR: &str = "double_scalar";
    match dev.poll_attribute(PROBE_ATTR, 3000).await {
        Ok(()) => {
            let status = dev
                .polling_status()
                .await
                .unwrap_or_else(|e| panic!("polling_status (attr): {e:?}"));
            assert!(
                status
                    .iter()
                    .any(|line| line.to_lowercase().contains(&PROBE_ATTR.to_lowercase())),
                "polling_status should list the attribute we just added: {status:?}"
            );
            dev.update_attribute_poll_period(PROBE_ATTR, 3500)
                .await
                .unwrap_or_else(|e| panic!("update_attribute_poll_period: {e:?}"));
            dev.stop_poll_attribute(PROBE_ATTR)
                .await
                .unwrap_or_else(|e| panic!("stop_poll_attribute: {e:?}"));
        }
        Err(tango_client::AdminOpError::Invoke(tango_client::InvokeError::DevFailed(f)))
            if f.errors.iter().any(|e| e.reason == "API_AlreadyPolled") =>
        {
            eprintln!("skip poll_attribute assertions: {PROBE_ATTR} is already polled by another live consumer");
        }
        Err(e) => panic!("poll_attribute({PROBE_ATTR}): {e:?}"),
    }

    // --- locking: LockDevice / DevLockStatus / UnLockDevice ---

    assert!(
        !dev.is_locked()
            .await
            .unwrap_or_else(|e| panic!("is_locked (pre): {e:?}")),
        "device should not already be locked at the start of this test"
    );

    dev.lock(2).await.unwrap_or_else(|e| panic!("lock: {e:?}"));
    assert!(dev
        .is_locked()
        .await
        .unwrap_or_else(|e| panic!("is_locked (post-lock): {e:?}")));
    assert!(dev
        .is_locked_by_me()
        .await
        .unwrap_or_else(|e| panic!("is_locked_by_me: {e:?}")));
    let locker = dev
        .get_locker()
        .await
        .unwrap_or_else(|e| panic!("get_locker: {e:?}"))
        .expect("device should report a locker while locked");
    assert_eq!(locker.pid, std::process::id());

    let remaining = dev
        .unlock(false)
        .await
        .unwrap_or_else(|e| panic!("unlock: {e:?}"));
    assert_eq!(
        remaining, 0,
        "single lock/unlock pair should fully release it"
    );
    assert!(!dev
        .is_locked()
        .await
        .unwrap_or_else(|e| panic!("is_locked (post-unlock): {e:?}")));
}

/// `ops/logging.rs` end to end against a real device — `AddLoggingTarget`/
/// `GetLoggingTarget`/`GetLoggingLevel`/`RemoveLoggingTarget`, none of which
/// had live coverage before (only unit-mocked). Uses a `"console::cout"`
/// target rather than `"file::..."`: this TangoTest instance is a shared
/// live consumer (see `admin_poll_and_lock_...`'s module doc), and a console
/// target has no filesystem side effect on the server to clean up — a file
/// target would leave (or require deleting) a log file on whatever host
/// runs the server.
#[tokio::test]
async fn logging_round_trips_against_a_live_device() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C5)"
        );
        return;
    };

    // `admin()` (every wrapper here goes through it) resolves through
    // `TANGO_HOST` env discovery, not `TANGO_LIVE_HOST` — same guard as
    // `admin_poll_and_lock_...`'s, see its module doc.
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

    const TARGET: &str = "console::cout";

    // `GetLoggingLevel` alone, regardless of target state — proves the
    // plain-`DevLong` reply path this crate's wrapper handles (the module
    // doc's broadcast-shape caveat is about a query this wrapper never
    // sends).
    dev.get_logging_level()
        .await
        .unwrap_or_else(|e| panic!("get_logging_level: {e:?}"));

    let before = dev
        .get_logging_target()
        .await
        .unwrap_or_else(|e| panic!("get_logging_target (before): {e:?}"));

    dev.add_logging_target(TARGET)
        .await
        .unwrap_or_else(|e| panic!("add_logging_target: {e:?}"));

    let after_add = dev
        .get_logging_target()
        .await
        .unwrap_or_else(|e| panic!("get_logging_target (after add): {e:?}"));
    assert!(
        after_add.iter().any(|t| t.contains(TARGET)),
        "get_logging_target should list {TARGET} after adding it: {after_add:?}"
    );

    dev.remove_logging_target(TARGET)
        .await
        .unwrap_or_else(|e| panic!("remove_logging_target: {e:?}"));

    let after_remove = dev
        .get_logging_target()
        .await
        .unwrap_or_else(|e| panic!("get_logging_target (after remove): {e:?}"));
    assert_eq!(
        after_remove, before,
        "removing the target we added should restore the original target list"
    );
}

/// `ops/properties.rs`'s device-level `get_property`/`put_property`/
/// `delete_property` against a real Database — untested until now (only the
/// underlying `Database` methods had live coverage, back in C3). Uses a
/// property name namespaced to this test so it cannot collide with a real
/// property another live consumer of this shared device depends on, and
/// deletes it again at the end regardless of assertion outcome... except
/// this test doesn't need a guard for that: `delete_property` on a name
/// that already does not exist is a no-op on the server, so simply calling
/// it unconditionally at the end (after the assertions that would panic
/// first) is enough — no cleanup-on-panic subtlety to get wrong here since
/// there is no persistent side effect to leave behind if an earlier
/// assertion panics other than the property this test itself just wrote.
#[tokio::test]
async fn device_property_round_trips_against_a_live_device() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 C5)"
        );
        return;
    };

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
    // SAFETY: restored by `TangoHostGuard`'s `Drop` before this test returns
    // — `properties.rs::database()` resolves through `TANGO_HOST`, same as
    // `admin_poll_and_lock_...`'s identical guard for `admin()`.
    unsafe { std::env::set_var("TANGO_HOST", format!("{db_host}:{db_port}")) };
    let _guard = TangoHostGuard(previous);

    let db = Database::from_corbaloc(&db_host, db_port)
        .unwrap_or_else(|e| panic!("build Database proxy: {e:?}"));
    let ior = db
        .import_device(&device_name)
        .await
        .unwrap_or_else(|e| panic!("import_device({device_name}): {e:?}"));
    let dev = DeviceProxy::from_ior_str(&ior).unwrap_or_else(|e| panic!("parse IOR: {e:?}"));

    const PROP: &str = "rust_client_live_test_prop";
    let mut props = std::collections::HashMap::new();
    props.insert(PROP.to_string(), vec!["live_value".to_string()]);

    dev.put_property(&props)
        .await
        .unwrap_or_else(|e| panic!("put_property: {e:?}"));

    let got = dev
        .get_property(&[PROP])
        .await
        .unwrap_or_else(|e| panic!("get_property (after put): {e:?}"));
    assert_eq!(got.get(PROP), Some(&vec!["live_value".to_string()]));

    dev.delete_property(&[PROP])
        .await
        .unwrap_or_else(|e| panic!("delete_property: {e:?}"));

    let got = dev
        .get_property(&[PROP])
        .await
        .unwrap_or_else(|e| panic!("get_property (after delete): {e:?}"));
    // Observed live behavior: a deleted (or never-set) device property is
    // absent from the reply entirely (`None`), not present with an empty
    // value list — unlike `DbGetDeviceAttributeProperty`'s "dummy on empty"
    // asymmetry `db.rs`'s module doc describes for a different op.
    assert!(
        got.get(PROP).is_none_or(Vec::is_empty),
        "a deleted device property should read back empty or absent, got {:?}",
        got.get(PROP)
    );
}

/// Live proof of `Group` (docs/18 post-C9): both `add` forms (exact name and
/// `*`-wildcard, the latter through the same `find_devices` `DbGetDeviceWideList`
/// query the earlier `Group` gap-closing test proves directly) resolving a
/// real device, then every fan-out op — `ping`, `command_inout` (the same
/// `DevLong` echo command `ops_round_trip_against_a_live_device` uses),
/// `read_attribute` — running against it end to end.
#[tokio::test]
async fn group_fans_out_against_a_live_device() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!("skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (Group)");
        return;
    };

    // `Group::add` resolves through `TANGO_HOST` (docs/18 decision 3 — no
    // Database handle is threaded through `Group`), so this test needs the
    // env var set, same as `new_resolves_a_device_name_through_tango_host`.
    // Safe under this crate's "one live test touches TANGO_HOST at a time"
    // rule (module doc) as long as the suite runs with `--test-threads=1`,
    // which live tests already require for an unrelated reason (the
    // connection-registry collision the module doc also describes).
    let previous = std::env::var("TANGO_HOST").ok();
    // SAFETY: restored below before this test returns.
    unsafe { std::env::set_var("TANGO_HOST", format!("{db_host}:{db_port}")) };

    let mut exact = Group::new("exact");
    let add_result = exact.add(&device_name).await;

    let (domain_family, _member) = device_name
        .rsplit_once('/')
        .unwrap_or_else(|| panic!("device name {device_name:?} has no domain/family/member shape"));
    let mut wildcard = Group::new("wildcard");
    let wildcard_add_result = wildcard.add(&format!("{domain_family}/*")).await;

    match previous {
        Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
        None => unsafe { std::env::remove_var("TANGO_HOST") },
    }

    add_result.unwrap_or_else(|e| panic!("Group::add({device_name}): {e:?}"));
    wildcard_add_result.unwrap_or_else(|e| panic!("Group::add({domain_family}/*): {e:?}"));

    assert_eq!(exact.get_device_list(true), vec![device_name.clone()]);
    assert!(
        wildcard
            .get_device_list(true)
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&device_name)),
        "{device_name} should be among the wildcard group's devices: {:?}",
        wildcard.get_device_list(true)
    );

    assert!(
        exact.ping(true).await,
        "ping should succeed for a live device"
    );

    let cmd_replies = exact
        .command_inout("DevLong", TangoAny::DevLong(4242), true)
        .await;
    assert_eq!(cmd_replies.len(), 1);
    assert_eq!(cmd_replies[0].device, device_name);
    match &cmd_replies[0].result {
        Some(Ok(TangoAny::DevLong(4242))) => {}
        other => panic!("expected Some(Ok(DevLong(4242))), got {other:?}"),
    }

    let attr_replies = exact.read_attribute("double_scalar", true).await;
    assert_eq!(attr_replies.len(), 1);
    assert_eq!(attr_replies[0].device, device_name);
    assert!(
        attr_replies[0].is_ok(),
        "read_attribute(double_scalar) should succeed: {:?}",
        attr_replies[0].result
    );
}
