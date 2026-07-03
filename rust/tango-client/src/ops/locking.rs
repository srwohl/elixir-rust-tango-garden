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
//! Also simplified: [`DeviceProxy::is_locked_by_me`] answers from this
//! process's pid only. cppTango's version additionally resolves the locker's
//! IP address against every local network interface to also recognize "my
//! process, reached through a different network path" — real, but
//! `ApiUtil::get_ip_from_if`-shaped interface enumeration, not wire fidelity.
//! [`DeviceProxy::get_locker`] exposes the raw locker info for a caller that
//! needs that comparison itself.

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

    /// Whether *this process* holds the lock — a same-pid check only, see
    /// the module doc for what that leaves out relative to cppTango.
    pub async fn is_locked_by_me(&self) -> Result<bool, AdminOpError> {
        Ok(match self.get_locker().await? {
            Some(locker) => locker.pid == std::process::id() && locker.java_uuid == [0, 0, 0, 0],
            None => false,
        })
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
        let status = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, 4242, 0, 0, 0, 0],
            svalue: vec![
                "Device test/device/1 is locked".to_string(),
                "127.0.0.1".to_string(),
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
        assert_eq!(locker.locker_host, "127.0.0.1");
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
}
