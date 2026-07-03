//! docs/16 §A "Attribute" — read/write/config, plus the wildcard
//! `get_attribute_config_5` call that doubles as attribute-name discovery
//! (the real Tango convention: `get_attribute_config(["All attributes"])`
//! returns every attribute, confirmed live against TangoTest — cppTango's
//! `AllAttr` constant, PyTango's `tango.constants.AllAttr`). Wire structs
//! lift to/project from `tango_types::canonical::Attribute`/
//! `AttributeConfig`, the same version-neutral shape the server facade
//! already projects to.

use tango_cdr::{Cdr, CdrWriter};
use tango_types::canonical::{self, Attribute, AttributeConfig};
use tango_types::generated::{AttributeValue_4, ClntIdent, DevSource};

use crate::device_proxy::{decode_reply, DeviceProxy, InvokeError};

/// The special name that means "every attribute" to `get_attribute_config_5`
/// — cppTango's `AllAttr_3` constant (`"All attributes_3"`), *not* the
/// plain `AllAttr` (`"All attributes"`, live-verified to be
/// `API_AttrNotFound` here): the `_3`-suffixed wildcard is what the
/// `_3`/`_5`-shaped `get_attribute_config_*` overloads actually recognize.
pub const ALL_ATTRIBUTES: &str = "All attributes_3";

fn clnt_ident() -> ClntIdent {
    ClntIdent::CPP(std::process::id())
}

impl DeviceProxy {
    /// `Device_5::get_attribute_config_5(names)`, lifted to the canonical,
    /// version-neutral `AttributeConfig`. Pass [`ALL_ATTRIBUTES`] for every
    /// attribute this device has.
    pub async fn get_attribute_config(
        &self,
        names: &[&str],
    ) -> Result<Vec<AttributeConfig>, InvokeError> {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let mut w = CdrWriter::new();
        names.cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(5, "get_attribute_config_5", &body).await?;
        let wire: Vec<tango_types::generated::AttributeConfig_5> = decode_reply(&reply)?;
        Ok(wire.iter().map(canonical::lift_AttributeConfig_5).collect())
    }

    /// Every attribute name this device has — `get_attribute_config` with
    /// the [`ALL_ATTRIBUTES`] wildcard, names only.
    pub async fn attribute_list(&self) -> Result<Vec<String>, InvokeError> {
        Ok(self
            .get_attribute_config(&[ALL_ATTRIBUTES])
            .await?
            .into_iter()
            .map(|c| c.name)
            .collect())
    }

    /// `Device_5::read_attributes_5([name], DEV, <this client's identity>)`,
    /// lifted to the canonical `Attribute`.
    pub async fn read_attribute(&self, name: &str) -> Result<Attribute, InvokeError> {
        let mut w = CdrWriter::new();
        vec![name.to_string()].cdr_encode(&mut w);
        DevSource::DEV.cdr_encode(&mut w);
        clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(5, "read_attributes_5", &body).await?;
        let wire: Vec<tango_types::generated::AttributeValue_5> = decode_reply(&reply)?;
        let v = wire.into_iter().next().ok_or(InvokeError::EmptyReply)?;
        Ok(canonical::lift_AttributeValue_5(&v))
    }

    /// `Device_4::write_attributes_4([value], <this client's identity>)`.
    /// `value` is projected to the wire `AttributeValue_4`; a canonical
    /// value this proxy's IDL version cannot express (docs/18 decision 5's
    /// version gate, applied here to the *carrier* rather than the op)
    /// reports [`InvokeError::Project`] rather than silently dropping data.
    pub async fn write_attribute(&self, value: &Attribute) -> Result<(), InvokeError> {
        let wire: AttributeValue_4 =
            canonical::project_AttributeValue_4(value).map_err(InvokeError::Project)?;

        let mut w = CdrWriter::new();
        vec![wire].cdr_encode(&mut w);
        clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        self.invoke(4, "write_attributes_4", &body).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::ByteOrder;
    use tango_giop::giop::{self, Version};
    use tango_types::generated::{
        AttrQuality, AttrValUnion, AttributeDim, AttributeValue_5, TimeVal,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    // `get_attribute_config`/`attribute_list` are a thin decode-then-lift
    // wrapper with no branching of their own; the live test
    // (tests/live_ops.rs-style, docs/18) is the proof for those. These
    // fixtures cover the two ops with actual logic: `read_attribute`'s
    // empty-reply guard and `write_attribute`'s project-then-encode path.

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

    fn sample_wire_value(name: &str, n: i32) -> AttributeValue_5 {
        AttributeValue_5 {
            value: AttrValUnion::ATT_LONG(vec![n]),
            quality: AttrQuality::ATTR_VALID,
            data_format: tango_types::generated::AttrDataFormat::SCALAR,
            data_type: 3, // DEV_LONG
            time: TimeVal {
                tv_sec: 0,
                tv_usec: 0,
                tv_nsec: 0,
            },
            name: name.to_string(),
            r_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
            err_list: Vec::new(),
        }
    }

    #[tokio::test]
    async fn read_attribute_lifts_the_wire_reply_to_the_canonical_shape() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let canned = sample_wire_value("long_scalar", 42);
        let expected = canonical::lift_AttributeValue_5(&canned);

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "read_attributes_5");
            stream
                .write_all(&reply_for(req.request_id, |w| vec![canned].cdr_encode(w)))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        let got = dev.read_attribute("long_scalar").await.expect("read");
        assert_eq!(got, expected);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn read_attribute_reports_an_empty_reply_instead_of_panicking() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            let empty: Vec<AttributeValue_5> = Vec::new();
            stream
                .write_all(&reply_for(req.request_id, |w| empty.cdr_encode(w)))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        let err = dev.read_attribute("long_scalar").await.unwrap_err();
        assert!(matches!(err, InvokeError::EmptyReply));

        server.await.unwrap();
    }

    #[tokio::test]
    async fn write_attribute_encodes_the_projected_wire_value() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let value = canonical::lift_AttributeValue_5(&sample_wire_value("long_scalar_w", 99));

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "write_attributes_4");

            let mut r = req.body_reader(&frame);
            let values = <Vec<AttributeValue_4> as Cdr>::cdr_decode(&mut r).unwrap();
            assert_eq!(values.len(), 1);
            assert_eq!(values[0].name, "long_scalar_w");
            assert_eq!(values[0].value, AttrValUnion::ATT_LONG(vec![99]));

            stream
                .write_all(&reply_for(req.request_id, |_w| {}))
                .await
                .unwrap();
        });

        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();
        dev.write_attribute(&value).await.expect("write");

        server.await.unwrap();
    }
}
