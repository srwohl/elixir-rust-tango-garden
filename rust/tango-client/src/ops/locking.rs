//! docs/16 §A "Locking" — thin `command_inout` calls on this device's admin
//! device (docs/16 §B: `LockDevice` `UnLockDevice` `DevLockStatus`).
//!
//! Deliberately not carried over from cppTango: the background thread that
//! periodically re-sends `LockDevice` before a lease (`lock_validity`
//! seconds) expires. That thread is `ApiUtil`-singleton machinery — exactly
//! the god object docs/18 is designed against (§ "The god objects we are
//! designing against") — not a wire behavior. A caller here holding a lock
//! past its validity window calls [`DeviceProxy::lock`] again before it
//! expires; there is no hidden timer.
//!
//! [`DeviceProxy::is_locked_by_me`] matches cppTango's own
//! `DeviceProxy::is_locked_by_me` (`devapi_base.cpp`) rather than a same-pid
//! shortcut: a PID match alone is a **false-positive risk**, not just an
//! incompleteness — two different hosts can reuse the same PID, and a
//! same-pid-only check would wrongly report "locked by me" for a lock held
//! by an unrelated process on another machine. cppTango's actual algorithm,
//! reproduced here: not locked -> `false`; locker PID != our PID, or the
//! locker is a Java client (non-zero `java_uuid`) -> `false`; otherwise
//! parse the locker's host out of the wire's `"giop:tcp:HOST:PORT"` (or
//! `"giop:tcp:[IPV6]:PORT"`, or `":unix:"`) form (`get_locker_host`) — a
//! `"localhost"` unix-socket locker is automatically us (same machine, same
//! PID, nothing more to check); otherwise the parsed host must match one of
//! *this* machine's own interface addresses (`ApiUtil::get_ip_from_if`,
//! here `if_addrs`) for a real match. `parse_locker_host` falls back to
//! treating its whole input as the host when it does not look like that
//! `"giop:..."` shape (cppTango throws `API_WrongLockingStatus` instead;
//! lenient parsing over a malformed status string is an ergonomic
//! divergence, not a wire-fidelity one).

use tango_types::generated::{DevVarLongStringArray, TangoAny};

use crate::admin::AdminOpError;
use crate::device_proxy::DeviceProxy;

/// [`DeviceProxy::get_locker`]'s answer when a device is locked — the wire's
/// own `DevLockStatus` fields, not cppTango's further-resolved hostname (see
/// the module doc).
#[derive(Debug, Clone, PartialEq)]
pub struct LockerInfo {
    /// The locker's OS process id, or `0` if the locker is a Java client
    /// (cppTango's own convention: pid `0` means "look at `java_uuid`
    /// instead").
    pub pid: u32,
    /// Present (and meaningful) only when `pid == 0`.
    pub java_uuid: [i32; 4],
    /// The locker's host, as the wire reports it (an IP address string, not
    /// a resolved hostname).
    pub locker_host: String,
    /// The locker's client class name; only meaningful for a Java locker.
    pub locker_class: String,
}

impl DeviceProxy {
    /// `LockDevice(device_name, lock_validity)` — locks this device for
    /// `lock_validity_secs` seconds. See the module doc: no automatic
    /// re-lock, the caller is responsible for calling this again before the
    /// lease expires.
    pub async fn lock(&self, lock_validity_secs: i32) -> Result<(), AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![lock_validity_secs],
            svalue: vec![name],
        });
        admin.command_inout("LockDevice", argin).await?;
        Ok(())
    }

    /// `UnLockDevice(device_name, force)` — releases this device's lock,
    /// returning the server's own post-release lock counter (`0` means fully
    /// unlocked; cppTango uses this to decide whether to keep re-locking in
    /// its background thread, not applicable here — see the module doc).
    pub async fn unlock(&self, force: bool) -> Result<i32, AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![if force { 1 } else { 0 }],
            svalue: vec![name],
        });
        let reply = admin.command_inout("UnLockDevice", argin).await?;
        match reply {
            TangoAny::DevLong(counter) => Ok(counter),
            other => Err(AdminOpError::UnexpectedReply(other)),
        }
    }

    /// Whether this device is currently locked (by anyone).
    pub async fn is_locked(&self) -> Result<bool, AdminOpError> {
        Ok(self
            .dev_lock_status()
            .await?
            .lvalue
            .first()
            .copied()
            .unwrap_or(0)
            > 0)
    }

    /// The human-readable locking status message `DevLockStatus` reports
    /// (e.g. `"Device <name> is not locked"`).
    pub async fn locking_status(&self) -> Result<String, AdminOpError> {
        Ok(self
            .dev_lock_status()
            .await?
            .svalue
            .into_iter()
            .next()
            .unwrap_or_default())
    }

    /// This device's locker, or `None` if it is not currently locked.
    pub async fn get_locker(&self) -> Result<Option<LockerInfo>, AdminOpError> {
        let status = self.dev_lock_status().await?;
        if status.lvalue.first().copied().unwrap_or(0) == 0 {
            return Ok(None);
        }
        let l = |i: usize| status.lvalue.get(i).copied().unwrap_or(0);
        let s = |i: usize| status.svalue.get(i).cloned().unwrap_or_default();
        Ok(Some(LockerInfo {
            pid: l(1) as u32,
            java_uuid: [l(2), l(3), l(4), l(5)],
            locker_host: s(1),
            locker_class: s(2),
        }))
    }

    /// Whether *this process* holds the lock — cppTango's own algorithm
    /// (same PID *and* same host), not a same-pid shortcut; see the module
    /// doc for why the shortcut alone is a false-positive risk, not just an
    /// incompleteness.
    pub async fn is_locked_by_me(&self) -> Result<bool, AdminOpError> {
        let locker = match self.get_locker().await? {
            Some(l) => l,
            None => return Ok(false),
        };
        if locker.pid != std::process::id() || locker.java_uuid != [0, 0, 0, 0] {
            return Ok(false);
        }

        let host = parse_locker_host(&locker.locker_host);
        if host == "localhost" {
            return Ok(true);
        }
        let host = normalize_ipv4_mapped(&host);
        Ok(local_ips().contains(&host))
    }

    /// `DevLockStatus(device_name) -> {lvalue: [locked, pid, uuid0..3],
    /// svalue: [status_message, locker_host, locker_class]}` — the one wire
    /// op every locking query above decodes, called fresh each time (no
    /// client-side caching, matching cppTango's own `ask_locking_status`).
    async fn dev_lock_status(&self) -> Result<DevVarLongStringArray, AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let reply = admin
            .command_inout("DevLockStatus", TangoAny::DevString(name))
            .await?;
        match reply {
            TangoAny::DevVarLongStringArray(v) => Ok(v),
            other => Err(AdminOpError::UnexpectedReply(other)),
        }
    }
}

/// The wire's raw `client_ip` (cppTango's own `client_addr::client_ip`,
/// e.g. `"giop:tcp:160.103.5.157:32989"` or `"giop:tcp:[::ffff:1.2.3.4]:1"`,
/// or containing `":unix:"` for a same-machine unix-socket connection) down
/// to just the host — cppTango's `DeviceProxy::get_locker_host`. Anything
/// not shaped like a `"giop:..."` address (including a bare host/IP) passes
/// through unchanged, a deliberately lenient fallback (see the module doc).
fn parse_locker_host(raw: &str) -> String {
    if raw.contains(":unix:") {
        return "localhost".to_string();
    }
    if !raw.starts_with("giop:") {
        return raw.to_string();
    }
    // splitn(3, ':') on "giop:tcp:<rest>" keeps every colon inside `<rest>`
    // together (the host:port or [ipv6]:port tail), rather than splitting on
    // every colon in the string.
    let rest = match raw.splitn(3, ':').nth(2) {
        Some(rest) => rest,
        None => return raw.to_string(),
    };
    if let Some(after_bracket) = rest.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or(rest).to_string()
    } else {
        rest.rsplit_once(':')
            .map_or(rest, |(host, _port)| host)
            .to_string()
    }
}

/// `"::ffff:a.b.c.d"` (IPv4-mapped IPv6, RFC 4291 §2.5.5.2) down to plain
/// `"a.b.c.d"`; anything else passes through unchanged. Not a cppTango
/// behavior to mirror — a client-side normalization this port needs that
/// cppTango's own comparison does not, because [`local_ips`] (matching
/// cppTango's own `get_ip_from_if`) only ever produces bare IPv4 strings,
/// while a dual-stack listener can report a same-machine peer's
/// `client_ip` in this mapped form (observed live: a loopback-adjacent
/// LAN connection through TangoTest came back
/// `"giop:tcp:[::ffff:192.168.1.48]:52408"`). Skipping this normalization
/// would make [`DeviceProxy::is_locked_by_me`] wrongly answer `false` for
/// a lock this same process actually holds, on any dual-stack host — a
/// correctness gap, not a parity nicety.
fn normalize_ipv4_mapped(host: &str) -> String {
    host.parse::<std::net::Ipv6Addr>()
        .ok()
        .and_then(|v6| v6.to_ipv4_mapped())
        .map(|v4| v4.to_string())
        .unwrap_or_else(|| host.to_string())
}

/// This machine's own IPv4 interface addresses, as plain dotted-quad
/// strings — cppTango's `ApiUtil::get_ip_from_if` (`getifaddrs` +
/// `getnameinfo(..., NI_NUMERICHOST)`, IPv4 only, loopback included). A
/// query failure (no interfaces readable) yields an empty list rather than
/// an error: [`DeviceProxy::is_locked_by_me`] treats "found no match" and
/// "could not check" the same way cppTango's own exception-on-failure
/// effectively would for this call's purpose — no interfaces to match
/// against means no interface-based match, not a hard error the caller of
/// a lock-ownership check should have to handle.
fn local_ips() -> Vec<String> {
    if_addrs::get_if_addrs()
        .into_iter()
        .flatten()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(v4) => Some(v4.to_string()),
            std::net::IpAddr::V6(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop::{self, Version};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn read_full_message(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Vec<u8> {
        let mut chunk = [0u8; 4096];
        loop {
            if buf.len() >= giop::MSG_HEADER_SIZE {
                let header = giop::parse_message_header(buf).expect("valid header");
                let total = giop::MSG_HEADER_SIZE + header.size as usize;
                if buf.len() >= total {
                    return buf.drain(..total).collect();
                }
            }
            let n = stream.read(&mut chunk).await.expect("read");
            assert!(n > 0, "peer closed before sending a full message");
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn reply_string(request_id: u32, s: &str) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| s.to_string().cdr_encode(w),
        )
    }

    fn reply_any(request_id: u32, value: &TangoAny) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| value.cdr_encode(w),
        )
    }

    /// See `ops/polling.rs`'s identical helper: one connection carries both
    /// requests, since `DeviceProxy` caches its connection handle across
    /// calls (docs/18b) and `self.name()`/`self.admin()` share `self`.
    async fn serve_device_and_admin_name(listener: TcpListener, name: &str, admin_corbaloc: &str) {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();

        let frame = read_full_message(&mut stream, &mut buf).await;
        let req = giop::parse_request(&frame).unwrap();
        assert_eq!(req.operation, "_get_name");
        stream
            .write_all(&reply_string(req.request_id, name))
            .await
            .unwrap();

        let frame = read_full_message(&mut stream, &mut buf).await;
        let req = giop::parse_request(&frame).unwrap();
        assert_eq!(req.operation, "_get_adm_name");
        stream
            .write_all(&reply_string(req.request_id, admin_corbaloc))
            .await
            .unwrap();
    }

    async fn serve_one_admin_command(listener: TcpListener, reply: TangoAny) -> (String, TangoAny) {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let frame = read_full_message(&mut stream, &mut buf).await;
        let req = giop::parse_request(&frame).unwrap();
        assert_eq!(req.operation, "command_inout_4");
        let mut r = req.body_reader(&frame);
        let command = String::cdr_decode(&mut r).unwrap();
        let argin = TangoAny::cdr_decode(&mut r).unwrap();
        stream
            .write_all(&reply_any(req.request_id, &reply))
            .await
            .unwrap();
        (command, argin)
    }

    async fn dev_and_admin_ports(
        admin_reply: TangoAny,
    ) -> (
        tokio::task::JoinHandle<(String, TangoAny)>,
        tokio::task::JoinHandle<()>,
        u16,
    ) {
        let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let admin_port = admin_listener.local_addr().unwrap().port();
        let admin_task = tokio::spawn(serve_one_admin_command(admin_listener, admin_reply));

        let dev_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dev_port = dev_listener.local_addr().unwrap().port();
        let admin_corbaloc = format!("corbaloc:iiop:127.0.0.1:{admin_port}/dserver/x/y");
        let dev_task = tokio::spawn(async move {
            serve_device_and_admin_name(dev_listener, "test/device/1", &admin_corbaloc).await;
        });

        (admin_task, dev_task, dev_port)
    }

    #[tokio::test]
    async fn lock_sends_lock_device_with_the_device_name_and_validity() {
        let (admin_task, dev_task, dev_port) = dev_and_admin_ports(TangoAny::DevVoid).await;

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        dev.lock(30).await.expect("lock");

        dev_task.await.unwrap();
        let (command, argin) = admin_task.await.unwrap();
        assert_eq!(command, "LockDevice");
        match argin {
            TangoAny::DevVarLongStringArray(v) => {
                assert_eq!(v.lvalue, vec![30]);
                assert_eq!(v.svalue, vec!["test/device/1".to_string()]);
            }
            other => panic!("unexpected argin: {other:?}"),
        }
    }

    #[tokio::test]
    async fn get_locker_decodes_a_locked_device_status() {
        // The wire's real shape (cppTango's `client_addr::client_ip`), not a
        // bare IP — `get_locker` hands it back verbatim; `is_locked_by_me`
        // is what parses it (see `parse_locker_host`'s own tests).
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, 4242, 0, 0, 0, 0],
            svalue: vec![
                "Device test/device/1 is locked".to_string(),
                "giop:tcp:127.0.0.1:32989".to_string(),
                String::new(),
            ],
        });
        let (admin_task, dev_task, dev_port) = dev_and_admin_ports(status).await;

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        let locker = dev.get_locker().await.expect("get_locker");

        dev_task.await.unwrap();
        let (command, argin) = admin_task.await.unwrap();
        assert_eq!(command, "DevLockStatus");
        assert_eq!(argin, TangoAny::DevString("test/device/1".to_string()));

        let locker = locker.expect("device is locked");
        assert_eq!(locker.pid, 4242);
        assert_eq!(locker.java_uuid, [0, 0, 0, 0]);
        assert_eq!(locker.locker_host, "giop:tcp:127.0.0.1:32989");
    }

    #[tokio::test]
    async fn get_locker_is_none_when_the_device_is_not_locked() {
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![0],
            svalue: vec!["Device test/device/1 is not locked".to_string()],
        });
        let (_admin_task, dev_task, dev_port) = dev_and_admin_ports(status).await;

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        let locker = dev.get_locker().await.expect("get_locker");

        dev_task.await.unwrap();
        assert_eq!(locker, None);
    }

    #[test]
    fn parse_locker_host_isolates_the_ip_from_cpptangos_client_ip_shape() {
        assert_eq!(
            parse_locker_host("giop:tcp:160.103.5.157:32989"),
            "160.103.5.157"
        );
        assert_eq!(
            parse_locker_host("giop:tcp:[::ffff:160.103.5.157]:32989"),
            "::ffff:160.103.5.157"
        );
        assert_eq!(parse_locker_host("giop:unix:/tmp/some.sock"), "localhost");
        // Lenient fallback (see the module doc): not a `"giop:..."` shape at
        // all, passed through unchanged rather than treated as an error.
        assert_eq!(parse_locker_host("127.0.0.1"), "127.0.0.1");
    }

    #[test]
    fn normalize_ipv4_mapped_unwraps_the_v4_address_and_passes_through_everything_else() {
        assert_eq!(normalize_ipv4_mapped("::ffff:192.168.1.48"), "192.168.1.48");
        assert_eq!(normalize_ipv4_mapped("192.168.1.48"), "192.168.1.48");
        // A genuine (non-mapped) IPv6 address: cppTango's own `get_ip_from_if`
        // is IPv4-only, so this has nothing to match against either way —
        // pass through unchanged rather than silently drop information.
        assert_eq!(normalize_ipv4_mapped("2001:db8::1"), "2001:db8::1");
    }

    async fn is_locked_by_me_with(status: TangoAny) -> bool {
        let (_admin_task, dev_task, dev_port) = dev_and_admin_ports(status).await;
        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        let result = dev.is_locked_by_me().await.expect("is_locked_by_me");
        dev_task.await.unwrap();
        result
    }

    #[tokio::test]
    async fn is_locked_by_me_is_false_when_not_locked() {
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![0],
            svalue: vec!["Device test/device/1 is not locked".to_string()],
        });
        assert!(!is_locked_by_me_with(status).await);
    }

    #[tokio::test]
    async fn is_locked_by_me_is_false_for_a_different_pid_on_the_same_host() {
        // Same host as this test process, but a locker PID that (almost
        // certainly) is not ours — proves the PID check still gates the
        // host comparison, not just an artifact of the host mismatching.
        let other_pid = std::process::id().wrapping_add(1);
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, other_pid as i32, 0, 0, 0, 0],
            svalue: vec![
                "locked".to_string(),
                "giop:unix:/tmp/some.sock".to_string(),
                String::new(),
            ],
        });
        assert!(!is_locked_by_me_with(status).await);
    }

    #[tokio::test]
    async fn is_locked_by_me_is_false_for_a_java_locker_even_with_our_pid() {
        // pid == 0 is cppTango's own "ignore lvalue[1], it's a Java locker"
        // signal; a non-zero java_uuid must short-circuit to `false` even
        // if lvalue[1] happened to coincide with our own PID.
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, std::process::id() as i32, 1, 0, 0, 0],
            svalue: vec![
                "locked".to_string(),
                "giop:unix:/tmp/some.sock".to_string(),
                "JavaClient".to_string(),
            ],
        });
        assert!(!is_locked_by_me_with(status).await);
    }

    #[tokio::test]
    async fn is_locked_by_me_is_true_for_our_pid_over_a_unix_socket() {
        // A `":unix:"` locker host is `parse_locker_host`'s "localhost"
        // fast path — true on a PID match alone, no interface enumeration
        // needed (see the module doc). The interface-enumeration branch
        // itself (a real, non-`localhost` host matching one of *this*
        // machine's addresses) is exercised live, not here — see
        // `tests/live_ops.rs`'s `admin_poll_and_lock_round_trip_against_a_live_device`.
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, std::process::id() as i32, 0, 0, 0, 0],
            svalue: vec![
                "locked".to_string(),
                "giop:unix:/tmp/some.sock".to_string(),
                String::new(),
            ],
        });
        assert!(is_locked_by_me_with(status).await);
    }
}
