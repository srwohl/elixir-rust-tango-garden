//! Discovery-driven live sweep: ask a real device what it has
//! (`command_list_query`, `get_attribute_config`), then exercise every
//! command and attribute with a value matching its declared type — the
//! generic "does the whole op matrix actually work against a real cppTango
//! peer" proof, in the spirit of PyTango's own
//! `get_attribute_list()` + read-every-attribute probes.
//!
//! Env-gated exactly like `tests/live_ops.rs` (`TANGO_LIVE_HOST` /
//! `TANGO_LIVE_DEVICE`), skipped by default:
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 TANGO_LIVE_DEVICE=sys/tg_test/1 \
//!   cargo test -p tango-client --test live_sweep -- --nocapture
//! ```
//!
//! ## What this does *not* do, on purpose
//!
//! A handful of TangoTest commands are excluded from the sweep entirely —
//! not "expected to fail", genuinely dangerous to a shared live device:
//! `CrashFromDevelopperThread`/`CrashFromOmniThread` kill the server process,
//! and `SwitchStates`/`Init` mutate the whole device's state machine rather
//! than one value, which would break every other attribute read for the
//! duration of this test (and for anything else polling the same device —
//! this TangoTest instance has a live hdbpp archiving pipeline attached).
//! Everything else TangoTest exposes is, by its own design, a per-value
//! echo with no cross-attribute side effects, which is what makes an
//! automated sweep safe here at all.
//!
//! Attribute writes use small fixed test values and are asserted to
//! succeed; a same-value readback is *checked and reported* but not
//! asserted, since a handful of TangoTest attributes (`ampli`, `freq`) feed
//! a computed waveform rather than echoing verbatim — this sweep is a wire
//! round-trip proof, not a claim about device-specific semantics.
//!
//! Live-verified wire quirk this sweep already accounts for: for a
//! READ_WRITE-class attribute, `Attribute.value`'s sequence is the read
//! elements *followed by* the write (set-point) elements concatenated —
//! `r_dim`/`w_dim` say where the split is (PyTango exposes the two halves
//! separately as `.value`/`.w_value`; the wire carries them as one
//! sequence). `read_part` below does that same split before comparing —
//! not a client bug, the raw wire shape a version-neutral `Attribute` is
//! supposed to preserve faithfully.

use tango_client::DeviceProxy;
use tango_types::canonical::Attribute;
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttrValUnion, AttrWriteType, AttributeDim, TangoAny, TimeVal,
};

const DENYLIST: &[&str] = &[
    "CrashFromDevelopperThread",
    "CrashFromOmniThread",
    "SwitchStates",
    "Init",
];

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

/// A representative value for a Tango `CmdArgType`/data-type code (the
/// numeric codes in `DevCmdInfo.in_type` and `AttributeConfig.data_type`),
/// as a scalar command argument. `None` for a code this sweep has no sample
/// for (that command/attribute is skipped, not failed).
fn sample_any(code: i32) -> Option<TangoAny> {
    Some(match code {
        0 => TangoAny::DevVoid,
        1 => TangoAny::DevBoolean(true),
        2 => TangoAny::DevShort(7),
        3 => TangoAny::DevLong(12345),
        4 => TangoAny::DevFloat(1.5),
        5 => TangoAny::DevDouble(2.5),
        6 => TangoAny::DevUshort(7),
        7 => TangoAny::DevUlong(12345),
        8 => TangoAny::DevString("sweep".to_string()),
        9 => TangoAny::DevVarCharArray(vec![1, 2, 3]),
        10 => TangoAny::DevVarShortArray(vec![1, 2, 3]),
        11 => TangoAny::DevVarLongArray(vec![1, 2, 3]),
        12 => TangoAny::DevVarFloatArray(vec![1.5, 2.5]),
        13 => TangoAny::DevVarDoubleArray(vec![1.5, 2.5]),
        14 => TangoAny::DevVarUshortArray(vec![1, 2, 3]),
        15 => TangoAny::DevVarUlongArray(vec![1, 2, 3]),
        16 => TangoAny::DevVarStringArray(vec!["a".to_string(), "b".to_string()]),
        22 => TangoAny::DevUchar(7),
        23 => TangoAny::DevLong64(12345),
        24 => TangoAny::DevUlong64(12345),
        _ => return None,
    })
}

/// As [`sample_any`], but the `AttrValUnion` shape a scalar attribute write
/// needs (each variant a one-element `Vec`, per the `AttrDataFormat::SCALAR`
/// wire convention).
fn sample_attr_value(code: i32) -> Option<AttrValUnion> {
    Some(match code {
        1 => AttrValUnion::ATT_BOOL(vec![true]),
        2 => AttrValUnion::ATT_SHORT(vec![7]),
        3 => AttrValUnion::ATT_LONG(vec![12345]),
        4 => AttrValUnion::ATT_FLOAT(vec![1.5]),
        5 => AttrValUnion::ATT_DOUBLE(vec![2.5]),
        6 => AttrValUnion::ATT_USHORT(vec![7]),
        7 => AttrValUnion::ATT_ULONG(vec![12345]),
        8 => AttrValUnion::ATT_STRING(vec!["sweep".to_string()]),
        22 => AttrValUnion::ATT_UCHAR(vec![7]),
        23 => AttrValUnion::ATT_LONG64(vec![12345]),
        24 => AttrValUnion::ATT_ULONG64(vec![12345]),
        _ => return None,
    })
}

/// The first `n` elements of an `AttrValUnion` — the "read" half of a
/// READ_WRITE attribute's `[read..., write...]` concatenated value sequence
/// (see the module doc). Variants this sweep never produces pass through
/// unchanged.
fn read_part(value: &AttrValUnion, n: usize) -> AttrValUnion {
    use AttrValUnion::*;
    match value.clone() {
        ATT_BOOL(v) => ATT_BOOL(v.into_iter().take(n).collect()),
        ATT_SHORT(v) => ATT_SHORT(v.into_iter().take(n).collect()),
        ATT_LONG(v) => ATT_LONG(v.into_iter().take(n).collect()),
        ATT_LONG64(v) => ATT_LONG64(v.into_iter().take(n).collect()),
        ATT_FLOAT(v) => ATT_FLOAT(v.into_iter().take(n).collect()),
        ATT_DOUBLE(v) => ATT_DOUBLE(v.into_iter().take(n).collect()),
        ATT_UCHAR(v) => ATT_UCHAR(v.into_iter().take(n).collect()),
        ATT_USHORT(v) => ATT_USHORT(v.into_iter().take(n).collect()),
        ATT_ULONG(v) => ATT_ULONG(v.into_iter().take(n).collect()),
        ATT_ULONG64(v) => ATT_ULONG64(v.into_iter().take(n).collect()),
        ATT_STRING(v) => ATT_STRING(v.into_iter().take(n).collect()),
        other => other,
    }
}

#[tokio::test]
async fn discovers_and_exercises_every_command_and_attribute() {
    let Some((db_host, db_port, device_name)) = live_env() else {
        eprintln!(
            "skip: TANGO_LIVE_HOST/TANGO_LIVE_DEVICE not set — no live Tango peer (docs/18 sweep)"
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
    let dev =
        DeviceProxy::from_ior_str(&v.svalue[1]).unwrap_or_else(|e| panic!("parse IOR: {e:?}"));

    // ---- commands ----
    let commands = dev
        .command_list_query()
        .await
        .unwrap_or_else(|e| panic!("command_list_query: {e:?}"));
    assert!(!commands.is_empty(), "device declared no commands at all");

    let mut command_failures = Vec::new();
    let mut command_skipped = Vec::new();
    for cmd in &commands {
        if DENYLIST.contains(&cmd.cmd_name.as_str()) {
            continue;
        }
        let Some(argin) = sample_any(cmd.in_type) else {
            command_skipped.push(format!("{} (in_type {})", cmd.cmd_name, cmd.in_type));
            continue;
        };
        match dev.command_inout(&cmd.cmd_name, argin.clone()).await {
            Ok(argout) => {
                if cmd.in_type == cmd.out_type && argout != argin {
                    command_failures.push(format!(
                        "{}: echoed {argout:?}, expected {argin:?}",
                        cmd.cmd_name
                    ));
                }
            }
            Err(e) => command_failures.push(format!("{}: {e:?}", cmd.cmd_name)),
        }
    }
    eprintln!(
        "commands: {} total, {} exercised, {} skipped (no sample value): {command_skipped:?}",
        commands.len(),
        commands.len() - command_skipped.len(),
        command_skipped.len()
    );
    assert!(
        command_failures.is_empty(),
        "command failures: {command_failures:#?}"
    );

    // ---- attributes ----
    let configs = dev
        .get_attribute_config(&[tango_client::ALL_ATTRIBUTES])
        .await
        .unwrap_or_else(|e| panic!("get_attribute_config: {e:?}"));
    assert!(!configs.is_empty(), "device declared no attributes at all");

    let mut read_failures = Vec::new();
    let mut write_failures = Vec::new();
    let mut readback_mismatches = Vec::new();
    let mut attr_skipped = Vec::new();

    for cfg in &configs {
        match dev.read_attribute(&cfg.name).await {
            Ok(_) => {}
            Err(e) => {
                read_failures.push(format!("{}: {e:?}", cfg.name));
                continue;
            }
        }

        let writable = matches!(
            cfg.writable,
            AttrWriteType::WRITE | AttrWriteType::READ_WRITE | AttrWriteType::READ_WITH_WRITE
        );
        if !writable || cfg.data_format != AttrDataFormat::SCALAR {
            continue;
        }
        let Some(value) = sample_attr_value(cfg.data_type) else {
            attr_skipped.push(format!("{} (data_type {})", cfg.name, cfg.data_type));
            continue;
        };

        // READ_WITH_WRITE attributes reject a direct write (live-verified:
        // "API_AttrNotWritable ... Attribute long_scalar_rww is not
        // writable"); the real Tango convention is that the write value
        // goes to a companion attribute named by `writable_attr_name`
        // (confirmed live: `long_scalar_rww`'s is `long_scalar_w`), and the
        // rww attribute's read reflects it back alongside its own value.
        let write_target = if cfg.writable == AttrWriteType::READ_WITH_WRITE {
            &cfg.writable_attr_name
        } else {
            &cfg.name
        };

        let attr = Attribute {
            value: value.clone(),
            quality: AttrQuality::ATTR_VALID,
            time: TimeVal {
                tv_sec: 0,
                tv_usec: 0,
                tv_nsec: 0,
            },
            name: write_target.clone(),
            r_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            err_list: Vec::new(),
            data_format: Some(AttrDataFormat::SCALAR),
            data_type: None,
        };
        if let Err(e) = dev.write_attribute(&attr).await {
            write_failures.push(format!("{write_target} (for {}): {e:?}", cfg.name));
            continue;
        }

        if cfg.writable != AttrWriteType::WRITE {
            if let Ok(readback) = dev.read_attribute(&cfg.name).await {
                let got = read_part(&readback.value, readback.r_dim.dim_x as usize);
                if got != value {
                    readback_mismatches.push(format!(
                        "{}: wrote {value:?} to {write_target}, read back {got:?} (full: {:?})",
                        cfg.name, readback.value
                    ));
                }
            }
        }
    }

    eprintln!(
        "attributes: {} total, {} skipped (no sample value or config unresolved): {attr_skipped:?}",
        configs.len(),
        attr_skipped.len()
    );
    if !readback_mismatches.is_empty() {
        eprintln!("readback mismatches (informational, not asserted): {readback_mismatches:#?}");
    }
    assert!(
        read_failures.is_empty(),
        "attribute read failures: {read_failures:#?}"
    );
    assert!(
        write_failures.is_empty(),
        "attribute write failures: {write_failures:#?}"
    );
}
