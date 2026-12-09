//! docs/16 §A "Attribute" — read/write/config, plus the wildcard
//! `get_attribute_config` call that doubles as attribute-name discovery
//! (the real Tango convention: `get_attribute_config([wildcard])` returns
//! every attribute). Two wildcards exist server-side, one per config shape
//! — `AllAttr` (`"All attributes"`) for the legacy `AttributeConfig`/`_2`,
//! `AllAttr_3` (`"All attributes_3"`) for the richer `AttributeConfig_3`/`_5`
//! (live-verified: `get_attribute_config_5` rejects the former with
//! `API_AttrNotFound`) — `attribute_list`/`all_attribute_config` pick the
//! right one internally so callers never need to know it. Wire structs lift
//! to/project from `tango_types::canonical::Attribute`/`AttributeConfig`,
//! the same version-neutral shape the server facade already projects to.

use tango_cdr::{Cdr, CdrWriter};
use tango_types::canonical::{self, Attribute, AttributeConfig};
use tango_types::generated::AttributeConfig as WireAttributeConfig;
use tango_types::generated::{
    AttributeConfig_2, AttributeConfig_3, AttributeConfig_5, AttributeValue_4, DevSource,
};

use crate::device_proxy::{decode_reply, DeviceProxy, InvokeError};

/// cppTango's `AllAttr_3`/`AllAttr` constants: which wildcard a device's
/// negotiated IDL version recognizes for "every attribute" (the `_3`-shaped
/// config wildcard is honoured from `get_attribute_config_3` onward).
fn all_attributes_wildcard(idl_version: u8) -> &'static str {
    if idl_version >= 3 {
        "All attributes_3"
    } else {
        "All attributes"
    }
}

impl DeviceProxy {
    /// Attribute config for `names`, at whatever `get_attribute_config*`
    /// shape this proxy's negotiated IDL version speaks — `_5` down to the
    /// base `Device::get_attribute_config` — lifted to the canonical,
    /// version-neutral `AttributeConfig`. Pass the version-appropriate
    /// wildcard (`all_attributes_wildcard`, used internally by
    /// [`DeviceProxy::attribute_list`]/[`DeviceProxy::all_attribute_config`])
    /// for every attribute this device has.
    pub async fn get_attribute_config(
        &self,
        names: &[&str],
    ) -> Result<Vec<AttributeConfig>, InvokeError> {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let mut w = CdrWriter::new();
        names.cdr_encode(&mut w);
        let body = w.into_bytes();

        let idl = self.idl_version();
        if idl >= 5 {
            let reply = self.invoke(5, "get_attribute_config_5", &body).await?;
            let wire: Vec<AttributeConfig_5> = decode_reply(&reply)?;
            Ok(wire.iter().map(canonical::lift_AttributeConfig_5).collect())
        } else if idl >= 3 {
            let reply = self.invoke(3, "get_attribute_config_3", &body).await?;
            let wire: Vec<AttributeConfig_3> = decode_reply(&reply)?;
            Ok(wire.iter().map(canonical::lift_AttributeConfig_3).collect())
        } else if idl >= 2 {
            let reply = self.invoke(2, "get_attribute_config_2", &body).await?;
            let wire: Vec<AttributeConfig_2> = decode_reply(&reply)?;
            Ok(wire.iter().map(canonical::lift_AttributeConfig_2).collect())
        } else {
            let reply = self.invoke(1, "get_attribute_config", &body).await?;
            let wire: Vec<WireAttributeConfig> = decode_reply(&reply)?;
            Ok(wire.iter().map(canonical::lift_AttributeConfig).collect())
        }
    }

    /// Every attribute config this device has — `get_attribute_config` with
    /// the version-appropriate wildcard.
    pub async fn all_attribute_config(&self) -> Result<Vec<AttributeConfig>, InvokeError> {
        self.get_attribute_config(&[all_attributes_wildcard(self.idl_version())])
            .await
    }

    /// Every attribute name this device has — [`DeviceProxy::all_attribute_config`],
    /// names only.
    pub async fn attribute_list(&self) -> Result<Vec<String>, InvokeError> {
        Ok(self
            .all_attribute_config()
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
        super::clnt_ident().cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(5, "read_attributes_5", &body).await?;
        let wire: Vec<tango_types::generated::AttributeValue_5> = decode_reply(&reply)?;
        let v = wire.into_iter().next().ok_or(InvokeError::EmptyReply)?;
        Ok(canonical::lift_AttributeValue_5(&v))
    }

    /// The write side of [`DeviceProxy::get_attribute_config`], at whatever
    /// `set_attribute_config*` shape this proxy's negotiated IDL version speaks —
    /// the round-trip cppTango archivers rely on to configure event
    /// properties *at the source* (`event_period`, `archive_period`,
    /// `abs_change`/`rel_change`, …): read the config, edit `event_prop`,
    /// write it back, and the server applies it live to a running device —
    /// no restart, no separate Database write (the server persists it).
    /// A canonical config this proxy's IDL version cannot express reports
    /// [`InvokeError::Project`] rather than silently dropping fields.
    pub async fn set_attribute_config(
        &self,
        configs: &[AttributeConfig],
    ) -> Result<(), InvokeError> {
        let idl = self.idl_version();
        if idl >= 5 {
            let wire: Vec<AttributeConfig_5> = configs
                .iter()
                .map(canonical::project_AttributeConfig_5)
                .collect::<Result<_, _>>()
                .map_err(InvokeError::Project)?;
            let mut w = CdrWriter::new();
            wire.cdr_encode(&mut w);
            super::clnt_ident().cdr_encode(&mut w);
            self.invoke(5, "set_attribute_config_5", &w.into_bytes())
                .await?;
        } else if idl >= 4 {
            // Device_4 keeps the `_3` config shape but adds the client
            // identity parameter (for locking checks), hence the distinct
            // op with an unchanged carrier.
            let wire: Vec<AttributeConfig_3> = configs
                .iter()
                .map(canonical::project_AttributeConfig_3)
                .collect::<Result<_, _>>()
                .map_err(InvokeError::Project)?;
            let mut w = CdrWriter::new();
            wire.cdr_encode(&mut w);
            super::clnt_ident().cdr_encode(&mut w);
            self.invoke(4, "set_attribute_config_4", &w.into_bytes())
                .await?;
        } else if idl >= 3 {
            let wire: Vec<AttributeConfig_3> = configs
                .iter()
                .map(canonical::project_AttributeConfig_3)
                .collect::<Result<_, _>>()
                .map_err(InvokeError::Project)?;
            let mut w = CdrWriter::new();
            wire.cdr_encode(&mut w);
            self.invoke(3, "set_attribute_config_3", &w.into_bytes())
                .await?;
        } else {
            let wire: Vec<WireAttributeConfig> = configs
                .iter()
                .map(canonical::project_AttributeConfig)
                .collect::<Result<_, _>>()
                .map_err(InvokeError::Project)?;
            let mut w = CdrWriter::new();
            wire.cdr_encode(&mut w);
            self.invoke(1, "set_attribute_config", &w.into_bytes())
                .await?;
        }
        Ok(())
    }

    /// `Device_4::write_attributes_4([value], <this client's identity>)`.
    /// `value` is projected to the wire `AttributeValue_4`; a canonical
    /// value this proxy's IDL version cannot express (docs/18 decision 5's
    /// version gate, applied here to the *carrier* rather than the op)
    /// reports [`InvokeError::Project`] rather than silently dropping data.
    pub async fn write_attribute(&self, value: &Attribute) -> Result<(), InvokeError> {
        let wire: AttributeValue_4 =
            canonical::project_AttributeValue_4(value).map_err(InvokeError::Project)?;

        self.invoke_request(
            4,
            "write_attributes_4",
            crate::connection::RequestBody::Encode(Box::new(move |w| {
                vec![wire].cdr_encode(w);
                super::clnt_ident().cdr_encode(w);
            })),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::ByteOrder;
    use tango_giop::giop::{self, Version};
    use tango_iiop::ior::Ior;
    use tango_types::generated::{AttrDataFormat, AttrQuality, AttrValUnion, AttrWriteType};
    use tango_types::generated::{AttributeDim, AttributeValue_5, DispLevel, TimeVal};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    // `get_attribute_config`'s version ladder is covered by
    // `get_attribute_config_dispatches_by_idl_version` below (which op each
    // tier calls); the live test (docs/18) is the proof of full data
    // fidelity. These other fixtures cover the ops with actual logic:
    // `read_attribute`'s empty-reply guard and `write_attribute`'s
    // project-then-encode path.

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
            data_format: AttrDataFormat::SCALAR,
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

    // Minimal-but-valid literals for each config shape the ladder can hit —
    // only `name` varies, so a config decoded from the "wrong" tier's reply
    // still looks wrong by name, proving which op actually ran.
    fn minimal_config(name: &str) -> WireAttributeConfig {
        WireAttributeConfig {
            name: name.to_string(),
            writable: AttrWriteType::READ,
            data_format: AttrDataFormat::SCALAR,
            data_type: 3,
            max_dim_x: 1,
            max_dim_y: 0,
            description: String::new(),
            label: String::new(),
            unit: String::new(),
            standard_unit: String::new(),
            display_unit: String::new(),
            format: String::new(),
            min_value: String::new(),
            max_value: String::new(),
            min_alarm: String::new(),
            max_alarm: String::new(),
            writable_attr_name: String::new(),
            extensions: Vec::new(),
        }
    }

    fn minimal_config_2(name: &str) -> AttributeConfig_2 {
        let c = minimal_config(name);
        AttributeConfig_2 {
            name: c.name,
            writable: c.writable,
            data_format: c.data_format,
            data_type: c.data_type,
            max_dim_x: c.max_dim_x,
            max_dim_y: c.max_dim_y,
            description: c.description,
            label: c.label,
            unit: c.unit,
            standard_unit: c.standard_unit,
            display_unit: c.display_unit,
            format: c.format,
            min_value: c.min_value,
            max_value: c.max_value,
            min_alarm: c.min_alarm,
            max_alarm: c.max_alarm,
            writable_attr_name: c.writable_attr_name,
            level: DispLevel::OPERATOR,
            extensions: c.extensions,
        }
    }

    fn minimal_config_3(name: &str) -> AttributeConfig_3 {
        let c2 = minimal_config_2(name);
        AttributeConfig_3 {
            name: c2.name,
            writable: c2.writable,
            data_format: c2.data_format,
            data_type: c2.data_type,
            max_dim_x: c2.max_dim_x,
            max_dim_y: c2.max_dim_y,
            description: c2.description,
            label: c2.label,
            unit: c2.unit,
            standard_unit: c2.standard_unit,
            display_unit: c2.display_unit,
            format: c2.format,
            min_value: c2.min_value,
            max_value: c2.max_value,
            writable_attr_name: c2.writable_attr_name,
            level: c2.level,
            att_alarm: tango_types::generated::AttributeAlarm {
                min_alarm: String::new(),
                max_alarm: String::new(),
                min_warning: String::new(),
                max_warning: String::new(),
                delta_t: String::new(),
                delta_val: String::new(),
                extensions: Vec::new(),
            },
            event_prop: tango_types::generated::EventProperties {
                ch_event: tango_types::generated::ChangeEventProp {
                    rel_change: String::new(),
                    abs_change: String::new(),
                    extensions: Vec::new(),
                },
                per_event: tango_types::generated::PeriodicEventProp {
                    period: String::new(),
                    extensions: Vec::new(),
                },
                arch_event: tango_types::generated::ArchiveEventProp {
                    rel_change: String::new(),
                    abs_change: String::new(),
                    period: String::new(),
                    extensions: Vec::new(),
                },
            },
            extensions: c2.extensions,
            sys_extensions: Vec::new(),
        }
    }

    fn minimal_config_5(name: &str) -> AttributeConfig_5 {
        let c3 = minimal_config_3(name);
        AttributeConfig_5 {
            name: c3.name,
            writable: c3.writable,
            data_format: c3.data_format,
            data_type: c3.data_type,
            memorized: false,
            mem_init: false,
            max_dim_x: c3.max_dim_x,
            max_dim_y: c3.max_dim_y,
            description: c3.description,
            label: c3.label,
            unit: c3.unit,
            standard_unit: c3.standard_unit,
            display_unit: c3.display_unit,
            format: c3.format,
            min_value: c3.min_value,
            max_value: c3.max_value,
            writable_attr_name: c3.writable_attr_name,
            level: c3.level,
            root_attr_name: String::new(),
            enum_labels: Vec::new(),
            att_alarm: c3.att_alarm,
            event_prop: c3.event_prop,
            extensions: c3.extensions,
            sys_extensions: c3.sys_extensions,
        }
    }

    /// Proves the ladder in `get_attribute_config` calls the op matching
    /// this proxy's negotiated `idl_version` — `_5` down to the unsuffixed
    /// base op — rather than always reaching for `_5`.
    #[tokio::test]
    async fn get_attribute_config_dispatches_by_idl_version() {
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

                let reply = match req.operation.as_str() {
                    "get_attribute_config_5" => reply_for(req.request_id, |w| {
                        vec![minimal_config_5("x")].cdr_encode(w)
                    }),
                    "get_attribute_config_3" => reply_for(req.request_id, |w| {
                        vec![minimal_config_3("x")].cdr_encode(w)
                    }),
                    "get_attribute_config_2" => reply_for(req.request_id, |w| {
                        vec![minimal_config_2("x")].cdr_encode(w)
                    }),
                    "get_attribute_config" => {
                        reply_for(req.request_id, |w| vec![minimal_config("x")].cdr_encode(w))
                    }
                    other => panic!("unexpected op {other}"),
                };
                stream.write_all(&reply).await.unwrap();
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
            let got = dev.get_attribute_config(&["x"]).await.expect("config");
            assert_eq!(got[0].name, "x");

            server.await.unwrap();
        }

        check(5, "get_attribute_config_5").await;
        check(3, "get_attribute_config_3").await;
        check(4, "get_attribute_config_3").await;
        check(2, "get_attribute_config_2").await;
        check(1, "get_attribute_config").await;
    }

    /// Proves the ladder in `set_attribute_config` calls the op matching
    /// this proxy's negotiated `idl_version` — including `set_attribute_config_4`,
    /// which `get_attribute_config`'s ladder has no counterpart for (the
    /// read side reuses `_3` at IDL 4; the write side has its own op because
    /// Device_4 added the client-identity parameter).
    #[tokio::test]
    async fn set_attribute_config_dispatches_by_idl_version() {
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

                // Decode the carrier the op prescribes, proving the body
                // actually holds that shape (not just the right op name).
                let mut r = req.body_reader(&frame);
                let name = match req.operation.as_str() {
                    "set_attribute_config_5" => <Vec<AttributeConfig_5> as Cdr>::cdr_decode(&mut r)
                        .unwrap()[0]
                        .name
                        .clone(),
                    "set_attribute_config_4" | "set_attribute_config_3" => {
                        <Vec<AttributeConfig_3> as Cdr>::cdr_decode(&mut r).unwrap()[0]
                            .name
                            .clone()
                    }
                    "set_attribute_config" => <Vec<WireAttributeConfig> as Cdr>::cdr_decode(&mut r)
                        .unwrap()[0]
                        .name
                        .clone(),
                    other => panic!("unexpected op {other}"),
                };
                assert_eq!(name, "x");

                stream
                    .write_all(&reply_for(req.request_id, |_w| {}))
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
            // A config lifted from the base shape projects at every tier
            // this test exercises the base op with; a `_5` lift covers the
            // richer tiers.
            let cfg = if idl_version >= 3 {
                canonical::lift_AttributeConfig_5(&minimal_config_5("x"))
            } else {
                canonical::lift_AttributeConfig(&minimal_config("x"))
            };
            dev.set_attribute_config(&[cfg]).await.expect("set config");

            server.await.unwrap();
        }

        check(5, "set_attribute_config_5").await;
        check(4, "set_attribute_config_4").await;
        check(3, "set_attribute_config_3").await;
        check(1, "set_attribute_config").await;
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
    async fn write_attribute_aligns_double_at_the_legacy_request_offset() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let mut value = canonical::lift_AttributeValue_5(&sample_wire_value("double_scalar_w", 0));
        value.value = AttrValUnion::ATT_DOUBLE(vec![3.25]);

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "write_attributes_4");
            assert_eq!(req.body_offset % 8, 4);

            let mut r = req.body_reader(&frame);
            let values = <Vec<AttributeValue_4> as Cdr>::cdr_decode(&mut r).unwrap();
            assert_eq!(values.len(), 1);
            assert_eq!(values[0].name, "double_scalar_w");
            assert_eq!(values[0].value, AttrValUnion::ATT_DOUBLE(vec![3.25]));
            let identity = tango_types::generated::ClntIdent::cdr_decode(&mut r).unwrap();
            assert_eq!(identity, crate::ops::clnt_ident());

            stream
                .write_all(&reply_for(req.request_id, |_w| {}))
                .await
                .unwrap();
        });

        let dev = DeviceProxy::from_corbaloc_str(&format!(
            "corbaloc:iiop:1.0@127.0.0.1:{port}/dev/a/123"
        ))
        .unwrap();
        dev.write_attribute(&value).await.expect("write");

        server.await.unwrap();
    }
}
