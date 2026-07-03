//! docs/16 §A "Pipe" — read/write/config, the `Device_5`-only structured-data
//! sibling to attributes (introduced alongside `Device_5`, so every op here
//! is a flat `invoke(5, ...)`, no version ladder the way attribute config
//! needs). `DevPipeData`'s nested-blob shape (`DevPipeDataElt` embedding
//! itself through `DevVarPipeDataEltArray`) needed the codegen's
//! `recursive_ref` gap closed first (docs/18 C4) — it is not a deprecated
//! corner, TangoTest itself serves two live pipes (`string_long_short_ro`,
//! `generic_blob_rw`), proven against both in `tests/live_ops.rs`.

use tango_cdr::{Cdr, CdrWriter};
use tango_types::generated::{DevPipeData, PipeConfig};

use crate::device_proxy::{decode_reply, DeviceProxy, InvokeError};

impl DeviceProxy {
    /// `Device_5::get_pipe_config_5(names) -> PipeConfigList`.
    pub async fn get_pipe_config(&self, names: &[&str]) -> Result<Vec<PipeConfig>, InvokeError> {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let mut w = CdrWriter::new();
        names.cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(5, "get_pipe_config_5", &body).await?;
        decode_reply(&reply)
    }

    /// `Device_5::set_pipe_config_5(new_conf, <this client's identity>)`.
    pub async fn set_pipe_config(&self, new_conf: &[PipeConfig]) -> Result<(), InvokeError> {
        let mut w = CdrWriter::new();
        new_conf.to_vec().cdr_encode(&mut w);
        super::clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        self.invoke(5, "set_pipe_config_5", &body).await?;
        Ok(())
    }

    /// `Device_5::read_pipe_5(name, <this client's identity>) -> DevPipeData`.
    pub async fn read_pipe(&self, name: &str) -> Result<DevPipeData, InvokeError> {
        let mut w = CdrWriter::new();
        name.to_string().cdr_encode(&mut w);
        super::clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(5, "read_pipe_5", &body).await?;
        decode_reply(&reply)
    }

    /// `Device_5::write_pipe_5(value, <this client's identity>)`.
    pub async fn write_pipe(&self, value: &DevPipeData) -> Result<(), InvokeError> {
        let mut w = CdrWriter::new();
        value.cdr_encode(&mut w);
        super::clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        self.invoke(5, "write_pipe_5", &body).await?;
        Ok(())
    }

    /// `Device_5::write_read_pipe_5(value, <this client's identity>) -> DevPipeData`.
    pub async fn write_read_pipe(&self, value: &DevPipeData) -> Result<DevPipeData, InvokeError> {
        let mut w = CdrWriter::new();
        value.cdr_encode(&mut w);
        super::clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(5, "write_read_pipe_5", &body).await?;
        decode_reply(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::ByteOrder;
    use tango_giop::giop::{self, Version};
    use tango_types::generated::{
        AttrValUnion, DevPipeBlob, DevPipeDataElt, DispLevel, PipeWriteType, TimeVal,
    };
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

    fn reply_for(request_id: u32, write: impl FnOnce(&mut tango_cdr::CdrWriter)) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            write,
        )
    }

    fn sample_pipe(name: &str) -> DevPipeData {
        DevPipeData {
            name: name.to_string(),
            time: TimeVal {
                tv_sec: 1,
                tv_usec: 2,
                tv_nsec: 0,
            },
            data_blob: DevPipeBlob {
                name: "root_blob".to_string(),
                blob_data: vec![DevPipeDataElt {
                    name: "str_elt".to_string(),
                    value: AttrValUnion::ATT_STRING(vec!["hello".to_string()]),
                    // The recursive slot — proof this is not just accepted by
                    // the type system but actually walked by encode/decode.
                    inner_blob: vec![DevPipeDataElt {
                        name: "nested".to_string(),
                        value: AttrValUnion::ATT_LONG(vec![7]),
                        inner_blob: Vec::new(),
                        inner_blob_name: String::new(),
                    }],
                    inner_blob_name: "nested_blob".to_string(),
                }],
            },
        }
    }

    #[tokio::test]
    async fn get_pipe_config_round_trips_over_a_real_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let canned = vec![PipeConfig {
            name: "generic_blob_rw".to_string(),
            description: String::new(),
            label: "generic_blob_rw".to_string(),
            level: DispLevel::OPERATOR,
            writable: PipeWriteType::PIPE_READ_WRITE,
            extensions: Vec::new(),
        }];
        let expected = canned.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "get_pipe_config_5");
            let mut r = req.body_reader(&frame);
            let names = Vec::<String>::cdr_decode(&mut r).unwrap();
            assert_eq!(names, vec!["generic_blob_rw".to_string()]);
            stream
                .write_all(&reply_for(req.request_id, |w| canned.cdr_encode(w)))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        let got = dev
            .get_pipe_config(&["generic_blob_rw"])
            .await
            .expect("get_pipe_config");
        assert_eq!(got, expected);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn read_pipe_decodes_a_nested_blob() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let canned = sample_pipe("string_long_short_ro");
        let expected = canned.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "read_pipe_5");
            stream
                .write_all(&reply_for(req.request_id, |w| canned.cdr_encode(w)))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        let got = dev
            .read_pipe("string_long_short_ro")
            .await
            .expect("read_pipe");
        assert_eq!(got, expected);
        assert_eq!(
            got.data_blob.blob_data[0].inner_blob[0].name, "nested",
            "the self-referential DevPipeDataElt element must decode, not just the outer struct"
        );

        server.await.unwrap();
    }

    #[tokio::test]
    async fn write_pipe_sends_the_value_then_client_identity() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let value = sample_pipe("generic_blob_rw");
        let expected = value.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "write_pipe_5");
            let mut r = req.body_reader(&frame);
            let got = DevPipeData::cdr_decode(&mut r).unwrap();
            assert_eq!(got, expected);
            stream
                .write_all(&reply_for(req.request_id, |_| {}))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        dev.write_pipe(&value).await.expect("write_pipe");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn write_read_pipe_round_trips() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let sent = sample_pipe("generic_blob_rw");
        let echoed = sent.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "write_read_pipe_5");
            stream
                .write_all(&reply_for(req.request_id, |w| echoed.cdr_encode(w)))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        let got = dev.write_read_pipe(&sent).await.expect("write_read_pipe");
        assert_eq!(got, sent);

        server.await.unwrap();
    }
}
