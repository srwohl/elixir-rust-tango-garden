//! docs/16 §A "Polling ctl" — thin `command_inout` calls on this device's
//! admin device (docs/16 §B: `AddObjPolling` `RemObjPolling`
//! `UpdObjPollingPeriod` `DevPollStatus`), no plumbing of their own beyond
//! resolving the admin device and this device's own name (docs/18 admin.rs).
//!
//! Not carried over from cppTango, a deliberate scope call (revisited and
//! confirmed, not just asserted — see docs/18b): `is_command_polled`/
//! `is_attribute_polled`/`get_command_poll_period`/`get_attribute_poll_period`.
//! cppTango derives all four by fetching [`DeviceProxy::polling_status`]'s
//! human-readable text and regex-shaped substring-searching it (`is_polled`
//! in `devapi_base.cpp`) — a client-side text parser over a display string,
//! not a separate wire op (docs/18 "ergonomics over cppTango parity": wire
//! fidelity is load-bearing, that parser is not) and nothing downstream of
//! this crate needs it yet. `polling_status` itself is exposed verbatim; a
//! caller wanting a typed answer can parse the (documented, stable) line
//! format themselves, or this can grow a real parser once something
//! actually needs one.
//!
//! Also not carried over: cppTango's client-side "is it already polled, Add
//! vs. Update" auto-detection (same parser, used as a pre-check before
//! choosing `AddObjPolling` vs `UpdObjPollingPeriod`). `poll_command`/
//! `poll_attribute` here call `AddObjPolling` directly; polling an
//! already-polled object surfaces the server's own `API_AlreadyPolled`
//! `DevFailed` rather than silently upgrading to an update — callers that
//! want add-or-update call [`DeviceProxy::update_polling_period`] themselves
//! after catching that fault.

use tango_types::generated::{DevVarLongStringArray, TangoAny};

use crate::admin::AdminOpError;
use crate::device_proxy::DeviceProxy;

impl DeviceProxy {
    /// `AddObjPolling` for a command — starts polling `cmd_name` at
    /// `period_ms`. Faults with `API_AlreadyPolled` if it is already polled
    /// (see the module doc).
    pub async fn poll_command(&self, cmd_name: &str, period_ms: i32) -> Result<(), AdminOpError> {
        self.add_obj_polling("command", cmd_name, period_ms).await
    }

    /// `AddObjPolling` for an attribute — starts polling `attr_name` at
    /// `period_ms`. Faults with `API_AlreadyPolled` if it is already polled.
    pub async fn poll_attribute(
        &self,
        attr_name: &str,
        period_ms: i32,
    ) -> Result<(), AdminOpError> {
        self.add_obj_polling("attribute", attr_name, period_ms)
            .await
    }

    /// `UpdObjPollingPeriod` for a command — changes the polling period of a
    /// command that is already polled.
    pub async fn update_command_poll_period(
        &self,
        cmd_name: &str,
        period_ms: i32,
    ) -> Result<(), AdminOpError> {
        self.upd_obj_polling_period("command", cmd_name, period_ms)
            .await
    }

    /// `UpdObjPollingPeriod` for an attribute — changes the polling period of
    /// an attribute that is already polled.
    pub async fn update_attribute_poll_period(
        &self,
        attr_name: &str,
        period_ms: i32,
    ) -> Result<(), AdminOpError> {
        self.upd_obj_polling_period("attribute", attr_name, period_ms)
            .await
    }

    /// `RemObjPolling` for a command — stops polling `cmd_name`.
    pub async fn stop_poll_command(&self, cmd_name: &str) -> Result<(), AdminOpError> {
        self.rem_obj_polling("command", cmd_name).await
    }

    /// `RemObjPolling` for an attribute — stops polling `attr_name`.
    pub async fn stop_poll_attribute(&self, attr_name: &str) -> Result<(), AdminOpError> {
        self.rem_obj_polling("attribute", attr_name).await
    }

    /// `DevPollStatus` — one human-readable line per polled command/attribute
    /// on this device (empty if nothing is polled).
    pub async fn polling_status(&self) -> Result<Vec<String>, AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let reply = admin
            .command_inout("DevPollStatus", TangoAny::DevString(name))
            .await?;
        match reply {
            TangoAny::DevVarStringArray(v) => Ok(v),
            other => Err(AdminOpError::UnexpectedReply(other)),
        }
    }

    async fn add_obj_polling(
        &self,
        kind: &str,
        obj_name: &str,
        period_ms: i32,
    ) -> Result<(), AdminOpError> {
        self.obj_polling_cmd("AddObjPolling", kind, obj_name, period_ms)
            .await
    }

    async fn upd_obj_polling_period(
        &self,
        kind: &str,
        obj_name: &str,
        period_ms: i32,
    ) -> Result<(), AdminOpError> {
        self.obj_polling_cmd("UpdObjPollingPeriod", kind, obj_name, period_ms)
            .await
    }

    /// `AddObjPolling`/`UpdObjPollingPeriod` share one argin shape:
    /// `{lvalue: [period_ms], svalue: [device_name, kind, obj_name]}`.
    async fn obj_polling_cmd(
        &self,
        command: &str,
        kind: &str,
        obj_name: &str,
        period_ms: i32,
    ) -> Result<(), AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![period_ms],
            svalue: vec![name, kind.to_string(), obj_name.to_string()],
        });
        admin.command_inout(command, argin).await?;
        Ok(())
    }

    async fn rem_obj_polling(&self, kind: &str, obj_name: &str) -> Result<(), AdminOpError> {
        let name = self.cached_name().await?;
        let admin = self.admin().await?;
        let argin = TangoAny::DevVarStringArray(vec![name, kind.to_string(), obj_name.to_string()]);
        admin.command_inout("RemObjPolling", argin).await?;
        Ok(())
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

    /// A target device that answers `_get_name` then `_get_adm_name` on one
    /// connection, pointing the admin lookup straight at `admin_corbaloc` (a
    /// plain corbaloc, not a Database-resolved name — `DeviceProxy::new`
    /// connects to it directly, no Database round trip needed in this
    /// test). One `accept()`, not two: `DeviceProxy` caches its connection
    /// handle across calls (docs/18b), so `self.name()` and `self.admin()`
    /// (via `self.adm_name()`) reuse the same physical connection.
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

    /// The admin device: answers one `command_inout`, records `(command,
    /// argin)`, replies with `reply`.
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

    #[tokio::test]
    async fn poll_command_resolves_the_admin_device_and_sends_add_obj_polling() {
        let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let admin_port = admin_listener.local_addr().unwrap().port();
        let admin_task = tokio::spawn(serve_one_admin_command(admin_listener, TangoAny::DevVoid));

        let dev_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dev_port = dev_listener.local_addr().unwrap().port();
        let admin_corbaloc = format!("corbaloc:iiop:127.0.0.1:{admin_port}/dserver/x/y");
        let dev_task = tokio::spawn(async move {
            serve_device_and_admin_name(dev_listener, "test/device/1", &admin_corbaloc).await;
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        dev.poll_command("Status", 1000)
            .await
            .expect("poll_command");

        dev_task.await.unwrap();
        let (command, argin) = admin_task.await.unwrap();
        assert_eq!(command, "AddObjPolling");
        match argin {
            TangoAny::DevVarLongStringArray(v) => {
                assert_eq!(v.lvalue, vec![1000]);
                assert_eq!(
                    v.svalue,
                    vec![
                        "test/device/1".to_string(),
                        "command".to_string(),
                        "Status".to_string(),
                    ]
                );
            }
            other => panic!("unexpected argin: {other:?}"),
        }
    }

    /// The perf-motivated reason `DeviceProxy::cached_name`/`cached_admin`
    /// exist at all (see their doc comments): two admin-forwarded calls on
    /// one proxy must resolve this device's name and admin device *once*,
    /// not once per call. Proven the same way the mock harness always
    /// proves connection reuse — by making the server-side stand-in for the
    /// re-derivation *unable* to answer a second time: `dev_task` serves
    /// exactly one `_get_name`/`_get_adm_name` exchange and then returns,
    /// so a second `poll_command`/`stop_poll_command` call that tried to
    /// re-resolve either would fail (or hang) against a peer that already
    /// went away, instead of quietly reusing the cache.
    #[tokio::test]
    async fn admin_and_name_resolution_is_cached_across_two_calls() {
        let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let admin_port = admin_listener.local_addr().unwrap().port();
        let admin_task = tokio::spawn(async move {
            let (mut stream, _) = admin_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut commands = Vec::new();
            for _ in 0..2 {
                let frame = read_full_message(&mut stream, &mut buf).await;
                let req = giop::parse_request(&frame).unwrap();
                assert_eq!(req.operation, "command_inout_4");
                let mut r = req.body_reader(&frame);
                commands.push(String::cdr_decode(&mut r).unwrap());
                let _argin = TangoAny::cdr_decode(&mut r).unwrap();
                stream
                    .write_all(&reply_any(req.request_id, &TangoAny::DevVoid))
                    .await
                    .unwrap();
            }
            commands
        });

        let dev_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dev_port = dev_listener.local_addr().unwrap().port();
        let admin_corbaloc = format!("corbaloc:iiop:127.0.0.1:{admin_port}/dserver/x/y");
        let dev_task = tokio::spawn(async move {
            serve_device_and_admin_name(dev_listener, "test/device/1", &admin_corbaloc).await;
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        dev.poll_command("Status", 1000)
            .await
            .expect("poll_command");
        dev.stop_poll_command("Status")
            .await
            .expect("stop_poll_command");

        dev_task.await.unwrap();
        let commands = admin_task.await.unwrap();
        assert_eq!(
            commands,
            vec!["AddObjPolling".to_string(), "RemObjPolling".to_string()]
        );
    }
}
