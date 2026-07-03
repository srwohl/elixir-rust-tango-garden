//! docs/16 §A "Command" — `command_inout`, the one op through which nearly
//! all Tango device-specific behavior is invoked. Version-gated exactly like
//! cppTango's own `Connection::command_inout` (`devapi_base.cpp`): every
//! call — not just ones an application marks as needing identification —
//! goes through `command_inout_4` (`DevSource` + `ClntIdent`) from `Device_4`
//! onward, `command_inout_2` (`DevSource` only) from `Device_2`, and the
//! base `command_inout` below that. This is not an optional enrichment: some
//! admin commands (`LockDevice`/`UnLockDevice`) are dispatched *through*
//! `command_inout` and check the server's per-request client-identification
//! state that only `command_inout_4`'s `ClntIdent` populates — calling them
//! via the base op faults with `API_ClientTooOld` regardless of anything
//! else the connection has done (docs/18b).
//!
//! The `DevSource` sent is [`DeviceProxy::source`] (default `CACHE_DEV`,
//! [`DeviceProxy::set_source`] to change it) — cppTango's own
//! `Connection::command_inout` reads its `local_source` from exactly this
//! per-connection setting (`check_and_reconnect(local_source, ...)` in
//! `devapi_base.cpp`), not a hardcoded `DEV`. Sending `DEV` unconditionally
//! would silently force every command to bypass the poll cache and hit the
//! device fresh, which is not what a default-configured cppTango client
//! does for an actively-polled command.

use tango_cdr::{Cdr, CdrWriter};
use tango_types::generated::{DevCmdInfo, TangoAny};

use crate::device_proxy::{decode_reply, DeviceProxy, InvokeError};

impl DeviceProxy {
    /// `Device::command_inout(command, argin) -> argout` — dispatched by
    /// this proxy's negotiated IDL version (see the module doc); the wire
    /// shape server-side dispatch expects for each variant is proven in
    /// `tango-server-api/tests/server_dispatch.rs`
    /// (`dispatch_decodes_and_encodes_corba_any`). `argin` is a closed-set
    /// Tango carrier ([`TangoAny::DevVoid`] for no input); each variant
    /// continues the same CDR stream (command name, then the `Any`, then
    /// whatever trailing fields that variant adds) so alignment matches the
    /// wire.
    pub async fn command_inout(
        &self,
        command: &str,
        argin: TangoAny,
    ) -> Result<TangoAny, InvokeError> {
        let mut w = CdrWriter::new();
        command.to_string().cdr_encode(&mut w);
        argin.cdr_encode(&mut w);

        let idl = self.idl_version();
        if idl >= 4 {
            self.source().cdr_encode(&mut w);
            super::clnt_ident().cdr_encode(&mut w);
            let body = w.into_bytes();
            let reply = self.invoke(4, "command_inout_4", &body).await?;
            decode_reply(&reply)
        } else if idl >= 2 {
            self.source().cdr_encode(&mut w);
            let body = w.into_bytes();
            let reply = self.invoke(2, "command_inout_2", &body).await?;
            decode_reply(&reply)
        } else {
            let body = w.into_bytes();
            let reply = self.invoke(1, "command_inout", &body).await?;
            decode_reply(&reply)
        }
    }

    /// `Device::command_list_query` — every command this device answers,
    /// with its declared `in_type`/`out_type` (the discovery half of the
    /// Command group; no arguments, nothing to encode).
    pub async fn command_list_query(&self) -> Result<Vec<DevCmdInfo>, InvokeError> {
        let reply = self.invoke(1, "command_list_query", &[]).await?;
        decode_reply(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::ByteOrder;
    use tango_giop::giop::{self, Version};
    use tango_iiop::ior::Ior;
    use tango_types::generated::DevSource;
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

    fn reply_for<T: Cdr>(request_id: u32, value: &T) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| value.cdr_encode(w),
        )
    }

    #[tokio::test]
    async fn command_list_query_decodes_the_discovered_commands() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let canned = vec![DevCmdInfo {
            cmd_name: "DevLong".to_string(),
            cmd_tag: 0,
            in_type: 3,
            out_type: 3,
            in_type_desc: String::new(),
            out_type_desc: String::new(),
        }];
        let expected = canned.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "command_list_query");
            stream
                .write_all(&reply_for(req.request_id, &canned))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        let got = dev.command_list_query().await.expect("command_list_query");
        assert_eq!(got, expected);

        server.await.unwrap();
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

    /// Proves `command_inout` dispatches every rung of the version ladder —
    /// `command_inout_4` (`Device_4`+), `command_inout_2` (`Device_2`/`_3`),
    /// and the base op below that (docs/18b) — not just the `_4` path every
    /// other test in this file happens to exercise via `from_corbaloc_str`'s
    /// idl-version fallback.
    #[tokio::test]
    async fn command_inout_dispatches_by_idl_version() {
        async fn check(idl_version: u8, expect_op: &'static str) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let expect_op_owned = expect_op.to_string();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let frame = read_full_message(&mut stream, &mut buf).await;
                let req = giop::parse_request(&frame).unwrap();
                assert_eq!(req.operation, expect_op_owned);
                stream
                    .write_all(&reply_any(req.request_id, &TangoAny::DevVoid))
                    .await
                    .unwrap();
            });

            let ior_str = Ior::build_versioned(
                format!("IDL:Tango/Device_{idl_version}:1.0"),
                "127.0.0.1",
                port,
                b"dev/a/1".to_vec(),
                (1, 0),
            )
            .encode();
            let dev = DeviceProxy::from_ior_str(&ior_str).unwrap();
            dev.command_inout("Status", TangoAny::DevVoid)
                .await
                .expect("command_inout");

            server.await.unwrap();
        }

        check(5, "command_inout_4").await;
        check(4, "command_inout_4").await;
        check(3, "command_inout_2").await;
        check(2, "command_inout_2").await;
        check(1, "command_inout").await;
    }

    /// The base `command_inout` (idl < 2) carries no `DevSource` at all —
    /// cppTango's own ladder only adds it from `command_inout_2` up
    /// (devapi_base.cpp: the `else` branch calls plain `dev->command_inout`,
    /// no `local_source` argument). Proven by decoding the wire body down to
    /// its last byte and finding nothing left, not just by the op name
    /// matching in the test above.
    #[tokio::test]
    async fn base_command_inout_sends_no_dev_source() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "command_inout");
            let mut r = req.body_reader(&frame);
            assert_eq!(String::cdr_decode(&mut r).unwrap(), "Status");
            assert_eq!(TangoAny::cdr_decode(&mut r).unwrap(), TangoAny::DevVoid);
            assert!(
                r.at_end(),
                "base command_inout must not send a trailing DevSource"
            );
            stream
                .write_all(&reply_any(req.request_id, &TangoAny::DevVoid))
                .await
                .unwrap();
        });

        let ior_str = Ior::build_versioned(
            "IDL:Tango/Device:1.0".to_string(),
            "127.0.0.1",
            port,
            b"dev/a/1".to_vec(),
            (1, 0),
        )
        .encode();
        let dev = DeviceProxy::from_ior_str(&ior_str).unwrap();
        dev.command_inout("Status", TangoAny::DevVoid)
            .await
            .expect("command_inout");

        server.await.unwrap();
    }

    /// [`DeviceProxy::source`] defaults to `CACHE_DEV` (cppTango's own
    /// `Connection` default — see the module doc), and
    /// [`DeviceProxy::set_source`] changes what every later `command_inout`
    /// actually puts on the wire, not just what `source()` reports back.
    #[tokio::test]
    async fn command_inout_sends_the_configured_dev_source() {
        async fn check(set: Option<DevSource>, expect: DevSource) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let frame = read_full_message(&mut stream, &mut buf).await;
                let req = giop::parse_request(&frame).unwrap();
                assert_eq!(req.operation, "command_inout_4");
                let mut r = req.body_reader(&frame);
                let _cmd = String::cdr_decode(&mut r).unwrap();
                let _argin = TangoAny::cdr_decode(&mut r).unwrap();
                let source = DevSource::cdr_decode(&mut r).unwrap();
                stream
                    .write_all(&reply_any(req.request_id, &TangoAny::DevVoid))
                    .await
                    .unwrap();
                source
            });

            let dev =
                DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                    .unwrap();
            if let Some(s) = set {
                dev.set_source(s);
            }
            assert_eq!(dev.source(), expect);
            dev.command_inout("Status", TangoAny::DevVoid)
                .await
                .expect("command_inout");

            let sent = server.await.unwrap();
            assert_eq!(sent, expect);
        }

        check(None, DevSource::CACHE_DEV).await;
        check(Some(DevSource::DEV), DevSource::DEV).await;
        check(Some(DevSource::CACHE), DevSource::CACHE).await;
    }
}
