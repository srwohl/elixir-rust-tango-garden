//! The async twin of `live_invoke.rs` (docs/18 C0): `AsyncTcpChannel`
//! invoking a real cppTango Database device over a live TCP connection,
//! driven by tokio instead of blocking `std::net`.
//!
//! Env-gated on `TANGO_LIVE_HOST` (`host:port`); skipped by default:
//!
//! ```text
//! TANGO_LIVE_HOST=localhost:10000 cargo test -p tango-iiop --features tokio --test live_invoke_async -- --nocapture
//! ```

#![cfg(feature = "tokio")]

use tango_cdr::{Cdr, CdrWriter};
use tango_giop::giop::{self, Version};
use tango_iiop::tokio::AsyncTcpChannel;

fn live_host() -> Option<(String, u16)> {
    let addr = std::env::var("TANGO_LIVE_HOST")
        .ok()
        .filter(|s| !s.is_empty())?;
    let (host, port) = addr
        .split_once(':')
        .unwrap_or_else(|| panic!("TANGO_LIVE_HOST must be host:port, got {addr:?}"));
    Some((
        host.to_string(),
        port.parse()
            .unwrap_or_else(|_| panic!("bad port in TANGO_LIVE_HOST: {addr:?}")),
    ))
}

#[tokio::test]
async fn is_a_device_5_against_a_live_tango_database() {
    let Some((host, port)) = live_host() else {
        eprintln!("skip: TANGO_LIVE_HOST not set — no live Tango peer to invoke (docs/18 C0)");
        return;
    };

    let mut channel = AsyncTcpChannel::connect(&host, port, Version::V1_0)
        .await
        .unwrap_or_else(|e| panic!("connect {host}:{port}: {e}"));

    let mut w = CdrWriter::new();
    "IDL:Tango/Device_5:1.0".to_string().cdr_encode(&mut w);
    let body = w.into_bytes();

    let reply = channel
        .invoke(b"database", "_is_a", &body)
        .await
        .unwrap_or_else(|e| panic!("invoke _is_a: {e:?}"));

    assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
    let mut r = reply.body_reader();
    let is_a_device_5 = bool::cdr_decode(&mut r).expect("decode boolean reply body");
    assert!(
        is_a_device_5,
        "the Database device should answer _is_a(\"IDL:Tango/Device_5:1.0\") with true"
    );
    assert!(r.at_end(), "reply body should decode exactly");
}
