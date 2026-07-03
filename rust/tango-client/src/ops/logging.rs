//! docs/16 §A "Logging" — thin `command_inout` calls on this device's admin
//! device (docs/16 §B: `AddLoggingTarget` `RemoveLoggingTarget`
//! `GetLoggingTarget` `GetLoggingLevel`).
//!
//! `get_logging_level`'s reply is *always* the `DevVarLongStringArray`
//! broadcast shape (`{lvalue: [level, ...], svalue: [device_name, ...]}`),
//! matched pairwise by index — confirmed against a live server
//! (`DServer::get_logging_level`/`Logging::get_logging_level` in
//! `dserverlog.cpp`/`logging.cpp` construct only this shape, never a bare
//! `DevLong`) after an earlier version of this wrapper assumed a
//! single-device query got a plain `DevLong` back and a live run promptly
//! proved that wrong. cppTango's own client (`DeviceProxy::get_logging_level`
//! in `devapi_base.cpp`) *tries* a plain-long extraction first and only
//! falls back to the array + case-insensitive device-name search when that
//! fails — but since the server never actually sends a bare long, that
//! fallback is cppTango's only real path too. [`DeviceProxy::get_logging_level`]
//! does the array search directly, matching the actual behavior; it still
//! accepts a plain `DevLong` if one ever arrives, as a lenient extra case
//! rather than a documented server behavior.

use tango_types::generated::TangoAny;

use crate::admin::AdminOpError;
use crate::device_proxy::DeviceProxy;

impl DeviceProxy {
    /// `AddLoggingTarget(device_name, target_type_name)` — `target_type_name`
    /// is cppTango's `"<type>::<name>"` convention, e.g. `"file::/tmp/dev.log"`
    /// or `"device::sys/log/1"`.
    pub async fn add_logging_target(&self, target_type_name: &str) -> Result<(), AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarStringArray(vec![name, target_type_name.to_string()]);
        admin.command_inout("AddLoggingTarget", argin).await?;
        Ok(())
    }

    /// `RemoveLoggingTarget(device_name, target_type_name)`.
    pub async fn remove_logging_target(&self, target_type_name: &str) -> Result<(), AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarStringArray(vec![name, target_type_name.to_string()]);
        admin.command_inout("RemoveLoggingTarget", argin).await?;
        Ok(())
    }

    /// `GetLoggingTarget(device_name) -> [target_type_name, ...]`.
    pub async fn get_logging_target(&self) -> Result<Vec<String>, AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let reply = admin
            .command_inout("GetLoggingTarget", TangoAny::DevString(name))
            .await?;
        match reply {
            TangoAny::DevVarStringArray(v) => Ok(v),
            other => Err(AdminOpError::UnexpectedReply(other)),
        }
    }

    /// `GetLoggingLevel([device_name]) -> {lvalue: [level, ...], svalue:
    /// [device_name, ...]}` — see the module doc for why this is the real
    /// (only observed) reply shape, matched case-insensitively by device
    /// name, cppTango's own fallback path.
    pub async fn get_logging_level(&self) -> Result<i32, AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarStringArray(vec![name.clone()]);
        let reply = admin.command_inout("GetLoggingLevel", argin).await?;
        match reply {
            // Never observed live (see the module doc), but harmless to accept.
            TangoAny::DevLong(level) => Ok(level),
            TangoAny::DevVarLongStringArray(arr) => {
                let target = name.to_lowercase();
                arr.svalue
                    .iter()
                    .position(|s| s.to_lowercase() == target)
                    .and_then(|i| arr.lvalue.get(i).copied())
                    .ok_or(AdminOpError::UnexpectedReply(
                        TangoAny::DevVarLongStringArray(arr),
                    ))
            }
            other => Err(AdminOpError::UnexpectedReply(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop::{self, Version};
    use tango_types::generated::DevVarLongStringArray;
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
    /// requests (`DeviceProxy` caches its connection handle across calls,
    /// docs/18b).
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
    async fn add_logging_target_sends_the_device_name_and_target() {
        let (admin_task, dev_task, dev_port) = dev_and_admin_ports(TangoAny::DevVoid).await;

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        dev.add_logging_target("file::/tmp/dev.log")
            .await
            .expect("add_logging_target");

        dev_task.await.unwrap();
        let (command, argin) = admin_task.await.unwrap();
        assert_eq!(command, "AddLoggingTarget");
        assert_eq!(
            argin,
            TangoAny::DevVarStringArray(vec![
                "test/device/1".to_string(),
                "file::/tmp/dev.log".to_string(),
            ])
        );
    }

    #[tokio::test]
    async fn get_logging_level_decodes_a_plain_dev_long() {
        let (admin_task, dev_task, dev_port) = dev_and_admin_ports(TangoAny::DevLong(3)).await;

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        let level = dev.get_logging_level().await.expect("get_logging_level");
        assert_eq!(level, 3);

        dev_task.await.unwrap();
        let (command, argin) = admin_task.await.unwrap();
        assert_eq!(command, "GetLoggingLevel");
        assert_eq!(
            argin,
            TangoAny::DevVarStringArray(vec!["test/device/1".to_string()])
        );
    }

    /// The real reply shape (see the module doc): a `DevVarLongStringArray`
    /// matched by device name, case-insensitively, cppTango's own behavior
    /// — not the plain-`DevLong` shape the test above covers defensively.
    #[tokio::test]
    async fn get_logging_level_matches_this_devices_name_in_the_broadcast_reply() {
        let reply = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, 4, 2],
            svalue: vec![
                "some/other/device".to_string(),
                // Case differs from what this proxy's own name resolves to
                // (`"test/device/1"`) — cppTango's match is case-insensitive.
                "TEST/DEVICE/1".to_string(),
                "yet/another/device".to_string(),
            ],
        });
        let (admin_task, dev_task, dev_port) = dev_and_admin_ports(reply).await;

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        let level = dev.get_logging_level().await.expect("get_logging_level");
        assert_eq!(level, 4);

        dev_task.await.unwrap();
        admin_task.await.unwrap();
    }
}
