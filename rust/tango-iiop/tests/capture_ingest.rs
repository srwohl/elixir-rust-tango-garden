//! Ingests live-cppTango GIOP captures recorded by `Tango.DeviceProxy.Capture`
//! (docs/15 §F.1). Env-gated on `TANGO_CAPTURE_DIR`; no captures are committed
//! to the repo, so by default this prints a skip note and passes trivially —
//! the same convention `device_proxy_live_tango_test.exs` uses on the Elixir
//! side. Generate a fresh set against a live Tango Database, then run this
//! against it:
//!
//! ```text
//! DOCKER_NET=host TANGO_HOST=localhost:10000 \
//!   TANGO_CAPTURE_DIR=/work/rust/fixtures/captures \
//!   scripts/mix.sh test --include live_tango test/tango/device_proxy_live_tango_test.exs
//!
//! TANGO_CAPTURE_DIR=/path/to/that/dir cargo test -p tango-iiop --test capture_ingest
//! ```
//!
//! For each `*.giop.json`: decode `request`/`reply` `raw_hex`, run
//! `giop::parse_request`/`parse_reply` and assert the recorded metadata
//! matches, then assert `ClientConnection::handle_input` on the raw reply
//! bytes (with the connection primed to the captured `request_id` via
//! `submit_raw_request`) yields the identical `Reply` event — the
//! transport-level proof, one layer above the bare framing parse.

use std::path::{Path, PathBuf};

use serde_json::Value;
use tango_giop::giop;
use tango_iiop::connection::{ClientConnection, Event};

fn hex_to_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn capture_files() -> Option<Vec<PathBuf>> {
    let dir = std::env::var("TANGO_CAPTURE_DIR")
        .ok()
        .filter(|d| !d.is_empty())?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {dir}: {e}"))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.ends_with(".giop.json"))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    Some(files)
}

#[test]
fn ingest_live_captures() {
    let Some(files) = capture_files() else {
        eprintln!("skip: TANGO_CAPTURE_DIR not set — no live captures to ingest (docs/17 T8)");
        return;
    };
    assert!(
        !files.is_empty(),
        "TANGO_CAPTURE_DIR is set but has no *.giop.json files"
    );

    for path in &files {
        check_capture(path);
    }
    println!(
        "[capture_ingest] verified {} live-cppTango capture(s)",
        files.len()
    );
}

fn check_capture(path: &Path) {
    let raw =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let fixture: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("{}: invalid JSON: {e}", path.display()));

    let request = &fixture["request"];
    let request_hex = request["raw_hex"]
        .as_str()
        .unwrap_or_else(|| panic!("{}: request.raw_hex missing", path.display()));
    let request_bytes = hex_to_bytes(request_hex);

    let parsed_request = giop::parse_request(&request_bytes)
        .unwrap_or_else(|e| panic!("{}: parse_request: {e:?}", path.display()));
    if let Some(id) = request["request_id"].as_u64() {
        assert_eq!(
            parsed_request.request_id as u64,
            id,
            "{}: request_id",
            path.display()
        );
    }
    if let Some(op) = request["operation"].as_str() {
        assert_eq!(
            parsed_request.operation,
            op,
            "{}: operation",
            path.display()
        );
    }
    if let Some(key_hex) = request["object_key_hex"].as_str() {
        assert_eq!(
            hex_encode(&parsed_request.object_key),
            key_hex,
            "{}: object_key",
            path.display()
        );
    }

    let reply = &fixture["reply"];
    let Some(reply_hex) = reply["raw_hex"].as_str() else {
        return; // no reply frame recorded (e.g. a transport-level error outcome)
    };
    let reply_bytes = hex_to_bytes(reply_hex);

    let parsed_reply = giop::parse_reply(&reply_bytes)
        .unwrap_or_else(|e| panic!("{}: parse_reply: {e:?}", path.display()));
    if let Some(id) = reply["request_id"].as_u64() {
        assert_eq!(
            parsed_reply.request_id as u64,
            id,
            "{}: reply request_id",
            path.display()
        );
    }
    if let Some(code) = reply["reply_status_code"].as_u64() {
        assert_eq!(
            parsed_reply.reply_status as u64,
            code,
            "{}: reply_status",
            path.display()
        );
    }

    // Transport-level proof: prime a fresh connection with the captured
    // request_id (by replaying the captured request bytes verbatim) and
    // assert handle_input on the captured reply bytes reproduces the same
    // Reply event `giop::parse_reply` decoded directly above.
    let mut conn = ClientConnection::new(giop::Version::V1_0);
    let request_id = conn
        .submit_raw_request(request_bytes)
        .unwrap_or_else(|e| panic!("{}: submit_raw_request: {e:?}", path.display()));
    conn.handle_input(&reply_bytes)
        .unwrap_or_else(|e| panic!("{}: handle_input: {e:?}", path.display()));
    match conn.poll_event() {
        Some(Event::Reply(got)) => {
            assert_eq!(got.request_id, request_id, "{}", path.display());
            assert_eq!(
                got.reply_status,
                parsed_reply.reply_status,
                "{}",
                path.display()
            );
            assert_eq!(
                got.message,
                reply_bytes,
                "{}: reassembled message must equal the raw capture",
                path.display()
            );
        }
        other => panic!(
            "{}: expected a Reply event from ClientConnection, got {other:?}",
            path.display()
        ),
    }
}
