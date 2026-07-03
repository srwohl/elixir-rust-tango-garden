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

use tango_cdr::{Cdr, CdrWriter};
use tango_types::generated::{DevCmdInfo, DevSource, TangoAny};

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
            DevSource::DEV.cdr_encode(&mut w);
            super::clnt_ident().cdr_encode(&mut w);
            let body = w.into_bytes();
            let reply = self.invoke(4, "command_inout_4", &body).await?;
            decode_reply(&reply)
        } else if idl >= 2 {
            DevSource::DEV.cdr_encode(&mut w);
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
}
