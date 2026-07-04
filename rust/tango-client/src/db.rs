//! docs/16 §A "Database" — the client wrapper around the Database device.
//! Built so far: `DbImportDevice` name resolution (docs/18 C3, what
//! [`crate::device_proxy::DeviceProxy::new_by_name`] needs) and the device
//! and class property vocabularies (get/put/delete, plain and attribute) —
//! `DbClass.cpp`'s own delegation to `Database::get/put/delete_class_*`
//! confirms the class-level commands are the device-level ones with a
//! different owning name, same wire convention. Pipe properties are
//! deliberately excluded (deprecated in Tango). The rest of the ~90 commands
//! docs/16 §A inventories (deletes-by-wildcard, aliases, browsing wildcards,
//! services) is later work, promoted out of here into `tango-db` once it
//! grows (docs/18 axis 1).
//!
//! Property values are decoded into plain `HashMap`s keyed by name rather
//! than cppTango's own `DbDatum`/`DbData` vector-of-pairs shape: nothing here
//! is bound to mirroring cppTango's internals, and a caller — a property
//! inspector GUI, a config loader — wants `properties.get("polled_attr")`,
//! not a linear scan.
//!
//! Cross-checked directly against cppTango's own client source
//! (`DatabaseInternal.cpp`'s decode/encode loops), not just the wire captures
//! this crate otherwise relies on, which caught a real asymmetry: a **plain
//! class property** (`DbGetClassProperty`) with nothing set comes back as
//! just `(name, "0")` — no dummy value — while every other property read
//! here (`DbGetDeviceProperty`, and both `DbGet{Device,Class}AttributeProperty2`)
//! carries one dummy value after the zero count. `parse_property_blocks`'s
//! `dummy_on_empty` flag is that distinction made explicit; get it wrong and
//! every property after the first zero-count one in the same reply
//! misaligns silently.

use std::collections::HashMap;

use tango_types::generated::TangoAny;

use crate::device_proxy::{DeviceProxy, InvokeError, NewError};

/// A client handle to a Tango Database device — the `database` corbaloc
/// object key at a `TANGO_HOST` endpoint (`sys/database/2` in cppTango's own
/// naming).
pub struct Database(DeviceProxy);

/// A failure from a `Database` operation.
#[derive(Debug, Clone)]
pub enum DbError {
    /// The `command_inout` itself failed (transport, version, or a
    /// `DevFailed` from the Database).
    Invoke(InvokeError),
    /// The Database knows this name but no running server currently exports
    /// it (`DbImportDevice`'s `lvalue[0] == 0` convention).
    NotExported { name: String },
    /// The reply's `Any` carrier was not the shape this command always
    /// answers with.
    UnexpectedReply(TangoAny),
    /// The reply was the right `Any` carrier, but its flat string layout
    /// didn't parse (truncated, or a non-numeric count where the wire
    /// convention always writes a decimal string).
    MalformedReply(String),
}

impl From<InvokeError> for DbError {
    fn from(e: InvokeError) -> Self {
        DbError::Invoke(e)
    }
}

/// Property values keyed by name (property name, or for an attribute block,
/// attribute name → its own properties): a single-valued property still
/// comes back as a one-element `Vec`, matching the wire's own convention.
pub type DbProperties = HashMap<String, Vec<String>>;

/// [`Database::get_device_property`]'s result.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceProperties {
    pub device: String,
    pub properties: DbProperties,
}

/// [`Database::get_device_attribute_property`]'s result: attribute name →
/// its properties.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceAttributeProperties {
    pub device: String,
    pub attributes: HashMap<String, DbProperties>,
}

/// [`Database::get_class_property`]'s result.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassProperties {
    pub class: String,
    pub properties: DbProperties,
}

/// [`Database::get_class_attribute_property`]'s result: attribute name →
/// its properties.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassAttributeProperties {
    pub class: String,
    pub attributes: HashMap<String, DbProperties>,
}

impl Database {
    /// Build a `Database` proxy from a `TANGO_HOST`-resolved `(host, port)`.
    pub fn from_corbaloc(host: &str, port: u16) -> Result<Self, NewError> {
        DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:{host}:{port}/database")).map(Self)
    }

    /// `DbImportDevice(name) -> IOR string`, the Database's name→endpoint
    /// resolution every `DeviceProxy::new_by_name` call needs.
    pub async fn import_device(&self, name: &str) -> Result<String, DbError> {
        let reply = self
            .0
            .command_inout("DbImportDevice", TangoAny::DevString(name.to_string()))
            .await?;
        let TangoAny::DevVarLongStringArray(v) = reply else {
            return Err(DbError::UnexpectedReply(reply));
        };
        let exported = v.lvalue.first().copied().unwrap_or(0) != 0;
        if !exported {
            return Err(DbError::NotExported {
                name: name.to_string(),
            });
        }
        v.svalue
            .get(1)
            .cloned()
            .ok_or(DbError::UnexpectedReply(TangoAny::DevVarLongStringArray(v)))
    }

    // ---- device property --------------------------------------------

    /// `DbGetDeviceProperty(device, names) -> {device, properties}` — free
    /// (device-level) property values. A name with nothing set is simply
    /// absent from `properties`, not an error (the Database's own
    /// convention: success with a zero count, never a fault).
    pub async fn get_device_property(
        &self,
        device: &str,
        names: &[&str],
    ) -> Result<DeviceProperties, DbError> {
        let argin = name_list_argin(device, names);
        let reply = self
            .0
            .command_inout("DbGetDeviceProperty", TangoAny::DevVarStringArray(argin))
            .await?;
        let (device, properties) = parse_flat_property_reply(reply, true, "DbGetDeviceProperty")?;
        Ok(DeviceProperties { device, properties })
    }

    /// `DbPutDeviceProperty(device, properties)` — set/overwrite device
    /// property values. A Database write; the reply carries no data.
    pub async fn put_device_property(
        &self,
        device: &str,
        properties: &DbProperties,
    ) -> Result<(), DbError> {
        let argin = encode_property_argin(device, properties);
        self.0
            .command_inout("DbPutDeviceProperty", TangoAny::DevVarStringArray(argin))
            .await?;
        Ok(())
    }

    /// `DbDeleteDeviceProperty(device, names)` — delete device properties.
    /// A Database write; the reply carries no data.
    pub async fn delete_device_property(
        &self,
        device: &str,
        names: &[&str],
    ) -> Result<(), DbError> {
        let argin = name_list_argin(device, names);
        self.0
            .command_inout("DbDeleteDeviceProperty", TangoAny::DevVarStringArray(argin))
            .await?;
        Ok(())
    }

    // ---- device attribute property ------------------------------------

    /// `DbGetDeviceAttributeProperty2(device, attrs) -> {device, attributes}`
    /// — device-level attribute property overrides (the modern `_2` form).
    pub async fn get_device_attribute_property(
        &self,
        device: &str,
        attrs: &[&str],
    ) -> Result<DeviceAttributeProperties, DbError> {
        let argin = name_list_argin(device, attrs);
        let reply = self
            .0
            .command_inout(
                "DbGetDeviceAttributeProperty2",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        let (device, attributes) =
            parse_flat_attribute_property_reply(reply, "DbGetDeviceAttributeProperty2")?;
        Ok(DeviceAttributeProperties { device, attributes })
    }

    /// `DbPutDeviceAttributeProperty2(device, attributes)` — set/overwrite
    /// device-level attribute property overrides. A Database write; the
    /// reply carries no data.
    pub async fn put_device_attribute_property(
        &self,
        device: &str,
        attributes: &HashMap<String, DbProperties>,
    ) -> Result<(), DbError> {
        let argin = encode_attribute_property_argin(device, attributes);
        self.0
            .command_inout(
                "DbPutDeviceAttributeProperty2",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        Ok(())
    }

    /// `DbDeleteDeviceAttributeProperty(device, attribute, names)` — delete
    /// properties of one device attribute (cppTango's own client scopes this
    /// call to a single attribute per call, unlike get/put). A Database
    /// write; the reply carries no data.
    pub async fn delete_device_attribute_property(
        &self,
        device: &str,
        attribute: &str,
        names: &[&str],
    ) -> Result<(), DbError> {
        let argin = attribute_delete_argin(device, attribute, names);
        self.0
            .command_inout(
                "DbDeleteDeviceAttributeProperty",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        Ok(())
    }

    // ---- class property -------------------------------------------------

    /// `DbGetClassProperty(class, names) -> {class, properties}` — class
    /// (not device-instance) property values, e.g. class-wide defaults.
    pub async fn get_class_property(
        &self,
        class: &str,
        names: &[&str],
    ) -> Result<ClassProperties, DbError> {
        let argin = name_list_argin(class, names);
        let reply = self
            .0
            .command_inout("DbGetClassProperty", TangoAny::DevVarStringArray(argin))
            .await?;
        // No dummy-on-empty here — see the module doc's asymmetry note.
        let (class, properties) = parse_flat_property_reply(reply, false, "DbGetClassProperty")?;
        Ok(ClassProperties { class, properties })
    }

    /// `DbPutClassProperty(class, properties)` — set/overwrite class
    /// property values. A Database write; the reply carries no data.
    pub async fn put_class_property(
        &self,
        class: &str,
        properties: &DbProperties,
    ) -> Result<(), DbError> {
        let argin = encode_property_argin(class, properties);
        self.0
            .command_inout("DbPutClassProperty", TangoAny::DevVarStringArray(argin))
            .await?;
        Ok(())
    }

    /// `DbDeleteClassProperty(class, names)` — delete class properties. A
    /// Database write; the reply carries no data.
    pub async fn delete_class_property(&self, class: &str, names: &[&str]) -> Result<(), DbError> {
        let argin = name_list_argin(class, names);
        self.0
            .command_inout("DbDeleteClassProperty", TangoAny::DevVarStringArray(argin))
            .await?;
        Ok(())
    }

    // ---- class attribute property ---------------------------------------

    /// `DbGetClassAttributeProperty2(class, attrs) -> {class, attributes}` —
    /// class-level attribute property defaults (the modern `_2` form).
    pub async fn get_class_attribute_property(
        &self,
        class: &str,
        attrs: &[&str],
    ) -> Result<ClassAttributeProperties, DbError> {
        let argin = name_list_argin(class, attrs);
        let reply = self
            .0
            .command_inout(
                "DbGetClassAttributeProperty2",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        let (class, attributes) =
            parse_flat_attribute_property_reply(reply, "DbGetClassAttributeProperty2")?;
        Ok(ClassAttributeProperties { class, attributes })
    }

    /// `DbPutClassAttributeProperty2(class, attributes)` — set/overwrite
    /// class-level attribute property defaults. A Database write; the reply
    /// carries no data.
    pub async fn put_class_attribute_property(
        &self,
        class: &str,
        attributes: &HashMap<String, DbProperties>,
    ) -> Result<(), DbError> {
        let argin = encode_attribute_property_argin(class, attributes);
        self.0
            .command_inout(
                "DbPutClassAttributeProperty2",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        Ok(())
    }

    /// `DbDeleteClassAttributeProperty(class, attribute, names)` — delete
    /// properties of one class attribute (scoped to a single attribute per
    /// call, same as the device-level equivalent). A Database write; the
    /// reply carries no data.
    pub async fn delete_class_attribute_property(
        &self,
        class: &str,
        attribute: &str,
        names: &[&str],
    ) -> Result<(), DbError> {
        let argin = attribute_delete_argin(class, attribute, names);
        self.0
            .command_inout(
                "DbDeleteClassAttributeProperty",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        Ok(())
    }

    /// `DbAddDevice(server, name, class)` — register a device with a server
    /// instance. A Database write; the reply carries no data.
    pub async fn add_device(&self, server: &str, name: &str, class: &str) -> Result<(), DbError> {
        let argin = vec![server.to_string(), name.to_string(), class.to_string()];
        self.0
            .command_inout("DbAddDevice", TangoAny::DevVarStringArray(argin))
            .await?;
        Ok(())
    }

    /// `DbGetDeviceWideList(filter) -> device names matching the pattern` —
    /// devices *registered* in the Database whose name matches a `*`-wildcard
    /// filter (e.g. `sys/tg_test/*`), whether currently exported/running or
    /// not. This is the exact command cppTango's `Group::add(pattern)`
    /// resolves through (`GroupElementFactory::resolve_device_names` →
    /// `Database::get_device_defined` → `DbGetDeviceWideList`) — closes the
    /// wildcard-lookup gap the docs/18 `Group` gap analysis flagged.
    pub async fn find_devices(&self, filter: &str) -> Result<Vec<String>, DbError> {
        let reply = self
            .0
            .command_inout(
                "DbGetDeviceWideList",
                TangoAny::DevString(filter.to_string()),
            )
            .await?;
        let TangoAny::DevVarStringArray(names) = reply else {
            return Err(DbError::UnexpectedReply(reply));
        };
        Ok(names)
    }

    /// `DbExportDevice(name, ior, host, pid, version)` — publish a running
    /// instance's IOR so `DbImportDevice` starts answering it. A Database
    /// write; the reply carries no data.
    pub async fn export_device(
        &self,
        name: &str,
        ior: &str,
        host: &str,
        pid: &str,
        version: &str,
    ) -> Result<(), DbError> {
        let argin = vec![
            name.to_string(),
            ior.to_string(),
            host.to_string(),
            pid.to_string(),
            version.to_string(),
        ];
        self.0
            .command_inout("DbExportDevice", TangoAny::DevVarStringArray(argin))
            .await?;
        Ok(())
    }
}

/// The argin shape every `DbGet*Property*`/`DbDelete*Property*` command
/// shares: the owning name (device/class) followed by the names in play.
fn name_list_argin(owner: &str, names: &[&str]) -> Vec<String> {
    std::iter::once(owner.to_string())
        .chain(names.iter().map(|s| s.to_string()))
        .collect()
}

/// `DbDelete{Device,Class}AttributeProperty`'s argin: owner, then the single
/// attribute it scopes to, then the property names to delete from it.
fn attribute_delete_argin(owner: &str, attribute: &str, names: &[&str]) -> Vec<String> {
    std::iter::once(owner.to_string())
        .chain(std::iter::once(attribute.to_string()))
        .chain(names.iter().map(|s| s.to_string()))
        .collect()
}

/// `DbPut{Device,Class}Property`'s argin: owner, count, then `(name,
/// n_values, value...)` blocks — the same flat shape the read side decodes,
/// with no dummy value on an explicitly-empty property (puts always encode
/// the real count).
fn encode_property_argin(owner: &str, properties: &DbProperties) -> Vec<String> {
    let mut argin = vec![owner.to_string(), properties.len().to_string()];
    for (name, values) in properties {
        argin.push(name.clone());
        argin.push(values.len().to_string());
        argin.extend(values.iter().cloned());
    }
    argin
}

/// `DbPut{Device,Class}AttributeProperty2`'s argin: owner, attribute count,
/// then per attribute `(attr_name, n_props, (name, n_values, value...)...)`.
fn encode_attribute_property_argin(
    owner: &str,
    attributes: &HashMap<String, DbProperties>,
) -> Vec<String> {
    let mut argin = vec![owner.to_string(), attributes.len().to_string()];
    for (attr_name, properties) in attributes {
        argin.push(attr_name.clone());
        argin.push(properties.len().to_string());
        for (name, values) in properties {
            argin.push(name.clone());
            argin.push(values.len().to_string());
            argin.extend(values.iter().cloned());
        }
    }
    argin
}

/// Decode a `DbGet{Device,Class}Property`-shaped reply: `[owner, n_props,
/// (name, n_values, value...)*]`. `dummy_on_empty` selects the module doc's
/// asymmetry — `true` for every property read except plain class properties.
fn parse_flat_property_reply(
    reply: TangoAny,
    dummy_on_empty: bool,
    what: &str,
) -> Result<(String, DbProperties), DbError> {
    let TangoAny::DevVarStringArray(list) = reply else {
        return Err(DbError::UnexpectedReply(reply));
    };
    let owner = list
        .first()
        .cloned()
        .ok_or_else(|| DbError::MalformedReply(format!("{what}: empty reply")))?;
    let n_props = parse_count(list.get(1), &format!("{what}: property count"))?;
    let (properties, _) =
        parse_property_blocks(&list[2.min(list.len())..], n_props, dummy_on_empty)?;
    Ok((owner, properties))
}

/// Decode a `DbGet{Device,Class}AttributeProperty2`-shaped reply: `[owner,
/// n_attrs, (attr_name, n_props, (name, n_values, value...)*)*]`. The
/// per-property blocks always carry the dummy-on-empty convention here (both
/// device and class attribute-property reads have it — only the plain class
/// property read omits it).
fn parse_flat_attribute_property_reply(
    reply: TangoAny,
    what: &str,
) -> Result<(String, HashMap<String, DbProperties>), DbError> {
    let TangoAny::DevVarStringArray(list) = reply else {
        return Err(DbError::UnexpectedReply(reply));
    };
    let owner = list
        .first()
        .cloned()
        .ok_or_else(|| DbError::MalformedReply(format!("{what}: empty reply")))?;
    let n_attrs = parse_count(list.get(1), &format!("{what}: attribute count"))?;

    let mut rest = &list[2.min(list.len())..];
    let mut attributes = HashMap::new();
    for _ in 0..n_attrs {
        let (attr_name, tail) = rest
            .split_first()
            .ok_or_else(|| DbError::MalformedReply(format!("{what}: truncated attribute name")))?;
        let n_props = parse_count(tail.first(), &format!("{what}: property count"))?;
        let (properties, consumed) =
            parse_property_blocks(&tail[1.min(tail.len())..], n_props, true)?;
        attributes.insert(attr_name.clone(), properties);
        rest = &tail[(1 + consumed).min(tail.len())..];
    }
    Ok((owner, attributes))
}

/// Consume `count` `(name, n_values, value...)` blocks from `rest`, returning
/// the parsed properties and how many elements were consumed.
///
/// `dummy_on_empty` (see the module doc's cross-checked asymmetry): when
/// `true`, `n_values == 0` still carries one dummy value on the wire that
/// must be skipped, not counted (live-verified against a real Database, not
/// just cppTango's source — see `tests/live_ops.rs`); when `false`
/// (`DbGetClassProperty` only), a zero count carries nothing extra. Either
/// way the property is recorded as absent, never as an empty `Vec`.
fn parse_property_blocks(
    rest: &[String],
    count: usize,
    dummy_on_empty: bool,
) -> Result<(DbProperties, usize), DbError> {
    let mut props = HashMap::new();
    let mut i = 0;
    for _ in 0..count {
        let name = rest
            .get(i)
            .cloned()
            .ok_or_else(|| DbError::MalformedReply("truncated property name".to_string()))?;
        i += 1;
        let n_values = parse_count(rest.get(i), &format!("property count for {name}"))?;
        i += 1;
        if n_values == 0 {
            if dummy_on_empty {
                i += 1; // skip the dummy placeholder value
            }
        } else {
            let values = rest
                .get(i..i + n_values)
                .ok_or_else(|| DbError::MalformedReply(format!("truncated values for {name}")))?;
            props.insert(name, values.to_vec());
            i += n_values;
        }
    }
    Ok((props, i))
}

fn parse_count(field: Option<&String>, what: &str) -> Result<usize, DbError> {
    field
        .ok_or_else(|| DbError::MalformedReply(format!("missing {what}")))?
        .trim()
        .parse()
        .map_err(|_| DbError::MalformedReply(format!("non-numeric {what}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop::{self, Version};
    use tango_types::generated::DevVarLongStringArray;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    // ---- pure parsing tests (no socket) ------------------------------

    #[test]
    fn parses_device_properties_including_an_unset_one() {
        let reply = TangoAny::DevVarStringArray(strs(&[
            "sys/tg_test/1",
            "2",
            "polled_attr",
            "2",
            "double_scalar",
            "1000",
            "unset_prop",
            "0",
            " ",
        ]));
        let (device, properties) = parse_flat_property_reply(reply, true, "test").expect("parse");
        assert_eq!(device, "sys/tg_test/1");
        assert_eq!(
            properties.get("polled_attr"),
            Some(&vec!["double_scalar".to_string(), "1000".to_string()])
        );
        assert!(
            !properties.contains_key("unset_prop"),
            "a zero-count property must be absent, not an empty Vec"
        );
    }

    #[test]
    fn parses_a_class_property_with_no_dummy_on_an_unset_value() {
        // The confirmed asymmetry (module doc): DbGetClassProperty's unset
        // properties carry NO dummy value, unlike every other property read.
        // Feeding this through the dummy_on_empty=true path would misalign
        // "next_prop"'s name/count as if they were "unset_prop"'s values.
        let reply = TangoAny::DevVarStringArray(strs(&[
            "TangoTest",
            "2",
            "unset_prop",
            "0",
            "next_prop",
            "1",
            "value",
        ]));
        let (class, properties) = parse_flat_property_reply(reply, false, "test").expect("parse");
        assert_eq!(class, "TangoTest");
        assert!(!properties.contains_key("unset_prop"));
        assert_eq!(
            properties.get("next_prop"),
            Some(&vec!["value".to_string()])
        );
    }

    #[test]
    fn parses_device_attribute_properties_nested() {
        let reply = TangoAny::DevVarStringArray(strs(&[
            "sys/tg_test/1",
            "1",
            "double_scalar",
            "2",
            "label",
            "1",
            "Double scalar",
            "unit",
            "1",
            "mm",
        ]));
        let (device, attributes) =
            parse_flat_attribute_property_reply(reply, "test").expect("parse");
        assert_eq!(device, "sys/tg_test/1");
        let attr = attributes
            .get("double_scalar")
            .expect("double_scalar attribute present");
        assert_eq!(attr.get("label"), Some(&vec!["Double scalar".to_string()]));
        assert_eq!(attr.get("unit"), Some(&vec!["mm".to_string()]));
    }

    #[test]
    fn rejects_a_reply_that_is_not_a_string_array() {
        let err = parse_flat_property_reply(TangoAny::DevLong(5), true, "test").unwrap_err();
        assert!(matches!(
            err,
            DbError::UnexpectedReply(TangoAny::DevLong(5))
        ));
    }

    #[test]
    fn reports_a_truncated_reply_instead_of_panicking() {
        let reply = TangoAny::DevVarStringArray(strs(&["sys/tg_test/1", "1", "polled_attr", "3"]));
        let err = parse_flat_property_reply(reply, true, "test").unwrap_err();
        assert!(matches!(err, DbError::MalformedReply(_)));
    }

    #[test]
    fn encodes_a_put_property_argin_with_the_real_count_and_no_dummy() {
        let mut properties = DbProperties::new();
        properties.insert(
            "polled_attr".to_string(),
            vec!["double_scalar".to_string(), "1000".to_string()],
        );
        let argin = encode_property_argin("sys/tg_test/1", &properties);
        assert_eq!(
            argin,
            vec![
                "sys/tg_test/1".to_string(),
                "1".to_string(),
                "polled_attr".to_string(),
                "2".to_string(),
                "double_scalar".to_string(),
                "1000".to_string(),
            ]
        );
    }

    // ---- socket-level tests -------------------------------------------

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

    fn reply_with(request_id: u32, reply: TangoAny) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| reply.cdr_encode(w),
        )
    }

    async fn run_one_shot_server(listener: TcpListener, reply: TangoAny) -> String {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
        assert_eq!(req.operation, "command_inout_4");
        stream
            .write_all(&reply_with(req.request_id, reply))
            .await
            .unwrap();
        req.operation.clone()
    }

    /// Runs `listener` once, decodes the request's `(command, DevVarStringArray)`
    /// body, hands it to `check`, then replies with an empty `DevVarStringArray`
    /// (the shape every write command in this module answers with).
    async fn check_argin_then_reply_empty(
        listener: TcpListener,
        check: impl FnOnce(&str, &[String]) + Send + 'static,
    ) {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let frame = read_full_message(&mut stream, &mut buf).await;
        let req = giop::parse_request(&frame).unwrap();
        assert_eq!(req.operation, "command_inout_4");

        let mut r = req.body_reader(&frame);
        let command = String::cdr_decode(&mut r).unwrap();
        let TangoAny::DevVarStringArray(argin) = TangoAny::cdr_decode(&mut r).unwrap() else {
            panic!("expected DevVarStringArray argin");
        };
        check(&command, &argin);

        stream
            .write_all(&reply_with(
                req.request_id,
                TangoAny::DevVarStringArray(Vec::new()),
            ))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn import_device_returns_the_ior_for_an_exported_device() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(run_one_shot_server(
            listener,
            TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                lvalue: vec![1],
                svalue: vec!["sys/tg_test/1".to_string(), "IOR:abc".to_string()],
            }),
        ));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        let ior = db.import_device("sys/tg_test/1").await.expect("import");
        assert_eq!(ior, "IOR:abc");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn import_device_reports_a_registered_but_unexported_name() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(run_one_shot_server(
            listener,
            TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                lvalue: vec![0],
                svalue: vec!["sys/tg_test/1".to_string(), "nada".to_string()],
            }),
        ));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        let err = db.import_device("sys/tg_test/1").await.unwrap_err();
        assert!(matches!(
            err,
            DbError::NotExported { name } if name == "sys/tg_test/1"
        ));

        server.await.unwrap();
    }

    #[tokio::test]
    async fn get_device_property_round_trips_over_a_real_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(run_one_shot_server(
            listener,
            TangoAny::DevVarStringArray(strs(&[
                "sys/tg_test/1",
                "1",
                "polled_attr",
                "2",
                "double_scalar",
                "1000",
            ])),
        ));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        let got = db
            .get_device_property("sys/tg_test/1", &["polled_attr"])
            .await
            .expect("get_device_property");
        assert_eq!(
            got.properties.get("polled_attr"),
            Some(&vec!["double_scalar".to_string(), "1000".to_string()])
        );

        let operation = server.await.unwrap();
        assert_eq!(operation, "command_inout_4");
    }

    #[tokio::test]
    async fn find_devices_sends_a_bare_filter_string_and_decodes_the_list() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "command_inout_4");

            let mut r = req.body_reader(&frame);
            let command = String::cdr_decode(&mut r).unwrap();
            assert_eq!(command, "DbGetDeviceWideList");
            let TangoAny::DevString(filter) = TangoAny::cdr_decode(&mut r).unwrap() else {
                panic!("expected a bare DevString argin, not a DevVarStringArray");
            };
            assert_eq!(filter, "sys/tg_test/*");

            stream
                .write_all(&reply_with(
                    req.request_id,
                    TangoAny::DevVarStringArray(strs(&["sys/tg_test/1", "sys/tg_test/2"])),
                ))
                .await
                .unwrap();
        });

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        let names = db
            .find_devices("sys/tg_test/*")
            .await
            .expect("find_devices");
        assert_eq!(
            names,
            vec!["sys/tg_test/1".to_string(), "sys/tg_test/2".to_string()]
        );

        server.await.unwrap();
    }

    #[tokio::test]
    async fn add_device_sends_the_expected_argin() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(check_argin_then_reply_empty(listener, |command, argin| {
            assert_eq!(command, "DbAddDevice");
            assert_eq!(
                argin,
                &[
                    "TangoTest/test".to_string(),
                    "sys/tg_test/2".to_string(),
                    "TangoTest".to_string(),
                ]
            );
        }));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        db.add_device("TangoTest/test", "sys/tg_test/2", "TangoTest")
            .await
            .expect("add_device");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn put_device_property_encodes_the_flat_shape() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(check_argin_then_reply_empty(listener, |command, argin| {
            assert_eq!(command, "DbPutDeviceProperty");
            assert_eq!(argin[0], "sys/tg_test/1");
            assert_eq!(argin[1], "1");
            assert_eq!(argin[2], "polled_attr");
            assert_eq!(argin[3], "2");
            assert_eq!(argin[4], "double_scalar");
            assert_eq!(argin[5], "1000");
        }));

        let mut properties = DbProperties::new();
        properties.insert(
            "polled_attr".to_string(),
            vec!["double_scalar".to_string(), "1000".to_string()],
        );

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        db.put_device_property("sys/tg_test/1", &properties)
            .await
            .expect("put_device_property");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn delete_device_property_sends_owner_then_names() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(check_argin_then_reply_empty(listener, |command, argin| {
            assert_eq!(command, "DbDeleteDeviceProperty");
            assert_eq!(
                argin,
                &["sys/tg_test/1".to_string(), "polled_attr".to_string()]
            );
        }));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        db.delete_device_property("sys/tg_test/1", &["polled_attr"])
            .await
            .expect("delete_device_property");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn delete_device_attribute_property_scopes_to_one_attribute() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(check_argin_then_reply_empty(listener, |command, argin| {
            assert_eq!(command, "DbDeleteDeviceAttributeProperty");
            assert_eq!(
                argin,
                &[
                    "sys/tg_test/1".to_string(),
                    "double_scalar".to_string(),
                    "label".to_string(),
                    "unit".to_string(),
                ]
            );
        }));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        db.delete_device_attribute_property("sys/tg_test/1", "double_scalar", &["label", "unit"])
            .await
            .expect("delete_device_attribute_property");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn get_class_property_uses_the_class_command_and_no_dummy_decode() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "command_inout_4");
            let mut r = req.body_reader(&frame);
            let command = String::cdr_decode(&mut r).unwrap();
            assert_eq!(command, "DbGetClassProperty");

            stream
                .write_all(&reply_with(
                    req.request_id,
                    TangoAny::DevVarStringArray(strs(&["TangoTest", "1", "unset_prop", "0"])),
                ))
                .await
                .unwrap();
        });

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        let got = db
            .get_class_property("TangoTest", &["unset_prop"])
            .await
            .expect("get_class_property");
        assert_eq!(got.class, "TangoTest");
        assert!(!got.properties.contains_key("unset_prop"));

        server.await.unwrap();
    }

    #[tokio::test]
    async fn put_class_attribute_property_encodes_nested_blocks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(check_argin_then_reply_empty(listener, |command, argin| {
            assert_eq!(command, "DbPutClassAttributeProperty2");
            assert_eq!(argin[0], "TangoTest");
            assert_eq!(argin[1], "1");
            assert_eq!(argin[2], "double_scalar");
            assert_eq!(argin[3], "1");
            assert_eq!(argin[4], "label");
            assert_eq!(argin[5], "1");
            assert_eq!(argin[6], "Double scalar");
        }));

        let mut properties = DbProperties::new();
        properties.insert("label".to_string(), vec!["Double scalar".to_string()]);
        let mut attributes = HashMap::new();
        attributes.insert("double_scalar".to_string(), properties);

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        db.put_class_attribute_property("TangoTest", &attributes)
            .await
            .expect("put_class_attribute_property");

        server.await.unwrap();
    }
}
