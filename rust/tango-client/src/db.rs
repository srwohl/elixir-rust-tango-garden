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

use tango_types::generated::{ErrSeverity, TangoAny};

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
    /// it.
    NotExported { name: String },
    /// The reply's `Any` carrier was not the shape this command always
    /// answers with.
    UnexpectedReply(TangoAny),
    /// The reply had the right `Any` carrier, but its layout or field values
    /// didn't match the command's wire format.
    MalformedReply(String),
}

impl DbError {
    /// Whether the Database definitively rejected a command as unknown.
    /// Matches the stock PyTango `DevFailed`: exactly one `ERR` entry with
    /// the case-sensitive reason `API_CommandNotFound`. Description and
    /// origin are ignored. Empty or mixed stacks and other errors do not match.
    pub fn is_command_not_found(&self) -> bool {
        matches!(self, Self::Invoke(InvokeError::DevFailed(failed))
            if matches!(failed.errors.as_slice(), [error]
                if error.severity == ErrSeverity::ERR && error.reason == "API_CommandNotFound"))
    }
}

impl From<InvokeError> for DbError {
    fn from(e: InvokeError) -> Self {
        DbError::Invoke(e)
    }
}

/// Registration metadata returned by [`Database::device_info`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbDeviceInfo {
    pub exported: bool,
    /// The stored IOR as-is. It may be empty or left over from an earlier export.
    pub ior: String,
    pub server: String,
    pub class: String,
}

/// A v1 Database lookup result, with the canonical device name even for an
/// alias lookup. Endpoints are opaque here and retain the Database's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbDeviceEndpoints {
    pub device: String,
    pub exported: bool,
    pub server: String,
    pub host: String,
    pub pid: i32,
    pub class: String,
    pub version: String,
    pub endpoints: Vec<String>,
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

    pub(crate) fn is_local(&self) -> bool {
        let (host, _) = self.0.endpoint();
        host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
    }

    /// `DbImportDevice(name) -> IOR string`, the Database's name→endpoint
    /// resolution every `DeviceProxy::new_by_name` call needs.
    pub async fn import_device(&self, name: &str) -> Result<String, DbError> {
        self.import_device_ior(name).await.map(|(_, ior)| ior)
    }

    async fn import_device_ior(&self, name: &str) -> Result<(String, String), DbError> {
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
        let [device, ior, ..] = v.svalue.as_slice() else {
            return Err(DbError::UnexpectedReply(TangoAny::DevVarLongStringArray(v)));
        };
        Ok((device.clone(), ior.clone()))
    }

    /// Return the canonical device name and IOR for negotiated legacy fallback.
    #[cfg(feature = "giop-quic")]
    pub(crate) async fn import_legacy_device(
        &self,
        name: &str,
    ) -> Result<(String, String), DbError> {
        let (device, ior) = self.import_device_ior(name).await?;
        if is_canonical_device_name(&device) {
            return Ok((device, ior));
        }

        // Stock PyTango echoes the lowercased input in svalue[0], even for
        // aliases. Only resolve a literal echoed alias, not a wildcard pattern.
        if device.is_empty()
            || device.contains(['/', '*', '\\'])
            || device.chars().any(|c| c.is_whitespace() || c.is_control())
            || (!device.eq_ignore_ascii_case(name) && device != name.to_lowercase())
        {
            return Err(DbError::MalformedReply(
                "DbImportDevice: expected a canonical device name or the requested alias".into(),
            ));
        }
        let reply = self
            .0
            .command_inout("DbGetAliasDevice", TangoAny::DevString(device))
            .await?;
        let TangoAny::DevString(canonical) = reply else {
            return Err(DbError::UnexpectedReply(reply));
        };
        if !is_canonical_device_name(&canonical) {
            return Err(DbError::MalformedReply(
                "DbGetAliasDevice: invalid canonical device name".into(),
            ));
        }
        Ok((canonical, ior))
    }

    /// Discover a device's ordered offers using the v1 negotiation contract.
    /// `accepts` is sent in order; an empty list requests all schemes.
    /// Filtered diagnostics are not retained. This never calls `DbImportDevice`.
    pub async fn import_device_endpoints(
        &self,
        name: &str,
        accepts: &[&str],
    ) -> Result<DbDeviceEndpoints, DbError> {
        let mut argin = vec!["negotiation=1".to_string(), format!("device={name}")];
        if self.is_local() {
            argin.push("client_host=localhost".to_string());
        }
        argin.extend(accepts.iter().map(|scheme| format!("accept={scheme}")));
        let reply = self
            .0
            .command_inout(
                "DbImportDeviceEndpoints",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        parse_device_endpoints_reply(reply)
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
        let reply = self
            .0
            .command_inout(
                "DbPutDeviceAttributeProperty2",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        expect_void(reply)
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

    /// `DbGetDeviceInfo(name)` — read registration metadata for a device name
    /// or alias, including when the device is not currently exported.
    pub async fn device_info(&self, name: &str) -> Result<DbDeviceInfo, DbError> {
        let reply = self
            .0
            .command_inout("DbGetDeviceInfo", TangoAny::DevString(name.to_string()))
            .await?;
        parse_device_info_reply(reply)
    }

    /// `DbGetDeviceClassList(server)` — list the `(device name, class)` pairs
    /// registered to a server instance, regardless of export state.
    pub async fn device_class_list(&self, server: &str) -> Result<Vec<(String, String)>, DbError> {
        let reply = self
            .0
            .command_inout(
                "DbGetDeviceClassList",
                TangoAny::DevString(server.to_string()),
            )
            .await?;
        parse_device_class_list(reply)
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

    /// `DbExportDeviceEndpoints` — publish a v1 offer in preference order.
    /// The legacy IOR stays separate and may be empty for a CORBA-free offer.
    pub async fn export_device_endpoints(
        &self,
        name: &str,
        ior: &str,
        host: &str,
        pid: &str,
        version: &str,
        endpoints: &[String],
    ) -> Result<(), DbError> {
        let mut argin = vec![
            "negotiation=1".to_string(),
            format!("device={name}"),
            format!("host={host}"),
            format!("pid={pid}"),
            format!("version={version}"),
            format!("ior={ior}"),
        ];
        argin.extend(
            endpoints
                .iter()
                .map(|endpoint| format!("endpoint={endpoint}")),
        );
        let reply = self
            .0
            .command_inout(
                "DbExportDeviceEndpoints",
                TangoAny::DevVarStringArray(argin),
            )
            .await?;
        expect_void(reply)
    }

    /// `DbUnExportDevice(name)` — withdraw an export without deleting its registration.
    pub async fn unexport_device(&self, name: &str) -> Result<(), DbError> {
        let reply = self
            .0
            .command_inout("DbUnExportDevice", TangoAny::DevString(name.to_string()))
            .await?;
        expect_void(reply)
    }

    /// `DbUnExportServer(server)` — withdraw all exports for a server instance
    /// without deleting its registrations. This command does not check IOR ownership.
    pub async fn unexport_server(&self, server: &str) -> Result<(), DbError> {
        let reply = self
            .0
            .command_inout("DbUnExportServer", TangoAny::DevString(server.to_string()))
            .await?;
        expect_void(reply)
    }
}

#[cfg(feature = "giop-quic")]
fn is_canonical_device_name(name: &str) -> bool {
    let mut parts = name.split('/');
    (0..3).all(|_| parts.next().is_some_and(|part| !part.is_empty()))
        && parts.next().is_none()
        && !name.contains('*')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn parse_device_endpoints_reply(reply: TangoAny) -> Result<DbDeviceEndpoints, DbError> {
    const FIELDS: [&str; 8] = [
        "negotiation",
        "device",
        "exported",
        "server",
        "host",
        "pid",
        "class",
        "version",
    ];
    let TangoAny::DevVarStringArray(lines) = reply else {
        return Err(DbError::UnexpectedReply(reply));
    };
    let malformed = |reason| DbError::MalformedReply(format!("DbImportDeviceEndpoints: {reason}"));
    let mut fields = HashMap::new();
    let mut endpoints = Vec::new();
    for line in &lines {
        let (key, value) = line
            .split_once('=')
            .filter(|(key, _)| !key.is_empty())
            .ok_or_else(|| malformed("expected a key=value entry"))?;
        if key == "endpoint" {
            if value.is_empty() {
                return Err(malformed("empty endpoint"));
            }
            endpoints.push(value.to_string());
        } else if FIELDS.contains(&key) && fields.insert(key, value).is_some() {
            return Err(DbError::MalformedReply(format!(
                "DbImportDeviceEndpoints: duplicate {key}"
            )));
        }
    }
    for key in FIELDS {
        if !fields.contains_key(key) {
            return Err(DbError::MalformedReply(format!(
                "DbImportDeviceEndpoints: missing {key}"
            )));
        }
    }
    if fields["negotiation"] != "1" {
        return Err(malformed("unsupported negotiation version"));
    }
    let device = fields["device"];
    if device.is_empty() || device.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(malformed("invalid canonical device name"));
    }
    let exported = match fields["exported"] {
        "0" if endpoints.is_empty() => false,
        "0" => return Err(malformed("unexported device has endpoints")),
        "1" => true,
        _ => return Err(malformed("invalid exported flag")),
    };
    let pid = fields["pid"]
        .parse()
        .map_err(|_| malformed("invalid pid"))?;
    Ok(DbDeviceEndpoints {
        device: device.to_string(),
        exported,
        server: fields["server"].to_string(),
        host: fields["host"].to_string(),
        pid,
        class: fields["class"].to_string(),
        version: fields["version"].to_string(),
        endpoints,
    })
}

fn expect_void(reply: TangoAny) -> Result<(), DbError> {
    match reply {
        TangoAny::DevVoid => Ok(()),
        other => Err(DbError::UnexpectedReply(other)),
    }
}

fn parse_device_class_list(reply: TangoAny) -> Result<Vec<(String, String)>, DbError> {
    let TangoAny::DevVarStringArray(entries) = reply else {
        return Err(DbError::UnexpectedReply(reply));
    };
    let mut entries = entries.into_iter();
    let mut pairs = Vec::with_capacity(entries.len() / 2);
    while let Some(name) = entries.next() {
        let class = entries.next().ok_or_else(|| {
            DbError::MalformedReply(format!("DbGetDeviceClassList: missing class for {name:?}"))
        })?;
        if name.trim().is_empty() || class.trim().is_empty() {
            return Err(DbError::MalformedReply(format!(
                "DbGetDeviceClassList: empty name or class in pair ({name:?}, {class:?})"
            )));
        }
        pairs.push((name, class));
    }
    Ok(pairs)
}

fn parse_device_info_reply(reply: TangoAny) -> Result<DbDeviceInfo, DbError> {
    let TangoAny::DevVarLongStringArray(info) = reply else {
        return Err(DbError::UnexpectedReply(reply));
    };
    // PyTango's SQLite get_device_info returns [exported, pid] and
    // [name/alias, ior, version, server, host, started, stopped, class].
    let [exported, _pid] = info.lvalue.as_slice() else {
        return Err(DbError::MalformedReply(format!(
            "DbGetDeviceInfo: expected 2 longs, got {}",
            info.lvalue.len()
        )));
    };
    let exported = match *exported {
        0 => false,
        1 => true,
        flag => {
            return Err(DbError::MalformedReply(format!(
                "DbGetDeviceInfo: invalid exported flag {flag}"
            )));
        }
    };
    let [_, ior, _, server, _, _, _, class]: [String; 8] =
        info.svalue.try_into().map_err(|strings: Vec<String>| {
            DbError::MalformedReply(format!(
                "DbGetDeviceInfo: expected 8 strings, got {}",
                strings.len()
            ))
        })?;
    Ok(DbDeviceInfo {
        exported,
        ior,
        server,
        class,
    })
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
    use tango_types::generated::{DevError, DevFailed, DevVarLongStringArray};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn device_info_reply(exported: i32, ior: &str) -> DevVarLongStringArray {
        DevVarLongStringArray {
            lvalue: vec![exported, 42],
            svalue: strs(&[
                "test-alias",
                ior,
                "5",
                "TangoTest/test",
                "localhost",
                "04-12-2026 at 12:00:00",
                "?",
                "TangoTest",
            ]),
        }
    }

    // ---- pure parsing tests (no socket) ------------------------------

    #[test]
    fn command_not_found_requires_a_single_exact_devfailed_error() {
        let error = DevError {
            reason: "API_CommandNotFound".into(),
            severity: ErrSeverity::ERR,
            desc: "Command D b not found".into(),
            origin: "Database".into(),
        };
        let db_error = |errors| DbError::Invoke(InvokeError::DevFailed(DevFailed { errors }));
        assert!(db_error(vec![error.clone()]).is_command_not_found());
        for errors in [
            vec![],
            vec![error.clone(), error.clone()],
            vec![DevError {
                severity: ErrSeverity::WARN,
                ..error.clone()
            }],
            vec![DevError {
                reason: "api_commandnotfound".into(),
                ..error
            }],
        ] {
            assert!(!db_error(errors).is_command_not_found());
        }
        assert!(
            !DbError::Invoke(InvokeError::UnknownException("API_CommandNotFound".into()))
                .is_command_not_found()
        );
    }

    #[test]
    fn device_info_rejects_wrong_carrier() {
        let err = parse_device_info_reply(TangoAny::DevVoid).unwrap_err();
        assert!(matches!(err, DbError::UnexpectedReply(TangoAny::DevVoid)));
    }

    #[test]
    fn device_info_rejects_invalid_lengths_and_exported_flag() {
        let good = device_info_reply(1, "IOR:abcd");
        for lvalue in [vec![1], vec![1, 42, 0], vec![2, 42]] {
            let reply = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                lvalue,
                svalue: good.svalue.clone(),
            });
            assert!(matches!(
                parse_device_info_reply(reply),
                Err(DbError::MalformedReply(_))
            ));
        }
        for svalue in [
            good.svalue[..7].to_vec(),
            [good.svalue, strs(&["extra"])].concat(),
        ] {
            let reply = TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                lvalue: good.lvalue.clone(),
                svalue,
            });
            assert!(matches!(
                parse_device_info_reply(reply),
                Err(DbError::MalformedReply(_))
            ));
        }
    }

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

    const DEVICE_ENDPOINTS_METADATA: &[&str] = &[
        "negotiation=1",
        "device=sys/test/1",
        "exported=1",
        "server=Test/1",
        "host=localhost",
        "pid=42",
        "class=Test",
        "version=5",
    ];

    #[test]
    fn rejects_missing_or_repeated_singletons_and_invalid_fields() {
        let parse = |values| parse_device_endpoints_reply(TangoAny::DevVarStringArray(values));
        for (index, field) in DEVICE_ENDPOINTS_METADATA.iter().enumerate() {
            let mut missing = strs(DEVICE_ENDPOINTS_METADATA);
            let duplicate = missing.remove(index);
            assert!(
                matches!(parse(missing), Err(DbError::MalformedReply(_))),
                "{field}"
            );
            let mut repeated = strs(DEVICE_ENDPOINTS_METADATA);
            repeated.push(duplicate);
            assert!(
                matches!(parse(repeated), Err(DbError::MalformedReply(_))),
                "{field}"
            );
        }
        for (index, field) in [
            (0, "negotiation=2"),
            (1, "device="),
            (2, "exported=false"),
            (5, "pid=NaN"),
        ] {
            let mut lines = strs(DEVICE_ENDPOINTS_METADATA);
            lines[index] = field.to_string();
            assert!(
                matches!(parse(lines), Err(DbError::MalformedReply(_))),
                "{field}"
            );
        }
    }

    #[test]
    fn unexported_device_cannot_offer_endpoints() {
        let mut lines = strs(DEVICE_ENDPOINTS_METADATA);
        lines[2] = "exported=0".into();
        let unexported = parse_device_endpoints_reply(TangoAny::DevVarStringArray(lines.clone()));
        assert!(!unexported.unwrap().exported);
        lines.push("endpoint=IOR:bad".into());
        assert!(matches!(
            parse_device_endpoints_reply(TangoAny::DevVarStringArray(lines)),
            Err(DbError::MalformedReply(_))
        ));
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

    /// Runs `listener` once, checks the decoded `(command, Any)` body, and replies.
    async fn check_argin_then_reply(
        listener: TcpListener,
        reply: TangoAny,
        check: impl FnOnce(&str, TangoAny) + Send + 'static,
    ) {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let frame = read_full_message(&mut stream, &mut buf).await;
        let req = giop::parse_request(&frame).unwrap();
        assert_eq!(req.operation, "command_inout_4");

        let mut r = req.body_reader(&frame);
        let command = String::cdr_decode(&mut r).unwrap();
        check(&command, TangoAny::cdr_decode(&mut r).unwrap());

        stream
            .write_all(&reply_with(req.request_id, reply))
            .await
            .unwrap();
    }

    async fn check_argin_then_reply_empty(
        listener: TcpListener,
        check: impl FnOnce(&str, &[String]) + Send + 'static,
    ) {
        check_argin_then_reply(
            listener,
            TangoAny::DevVarStringArray(Vec::new()),
            |command, argin| {
                let TangoAny::DevVarStringArray(argin) = argin else {
                    panic!("expected DevVarStringArray argin");
                };
                check(command, &argin);
            },
        )
        .await;
    }

    #[tokio::test]
    async fn import_device_returns_the_ior_for_an_exported_device() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(run_one_shot_server(
            listener,
            TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                lvalue: vec![1],
                svalue: vec!["test-alias".to_string(), "IOR:abc".to_string()],
            }),
        ));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        let ior = db.import_device("test-alias").await.expect("import");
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
    async fn device_info_sends_a_scalar_name_and_returns_registration_metadata() {
        for (exported, ior) in [(1, "IOR:abcd"), (0, "nada"), (1, "")] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(check_argin_then_reply(
                listener,
                TangoAny::DevVarLongStringArray(device_info_reply(exported, ior)),
                |command, argin| {
                    assert_eq!(command, "DbGetDeviceInfo");
                    assert_eq!(argin, TangoAny::DevString("test-alias".to_string()));
                },
            ));

            let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
            assert_eq!(
                db.device_info("test-alias").await.unwrap(),
                DbDeviceInfo {
                    exported: exported == 1,
                    ior: ior.to_string(),
                    server: "TangoTest/test".to_string(),
                    class: "TangoTest".to_string(),
                }
            );
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn import_device_endpoints_sends_ordered_accepts_and_keeps_only_offers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let db =
            Database::from_corbaloc("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let first = "giop+quic://127.0.0.1:4444?v=1&scope=host&key=a2V5";
        let last = "IOR:0100";
        let mut lines = strs(DEVICE_ENDPOINTS_METADATA);
        lines.extend(strs(&[
            &format!("endpoint={first}"),
            "filtered=IOR:not-even-an-IOR",
            "future=one",
            "future=two",
            &format!("endpoint={last}"),
        ]));
        let server = tokio::spawn(check_argin_then_reply(
            listener,
            TangoAny::DevVarStringArray(lines),
            |command, argin| {
                assert_eq!(command, "DbImportDeviceEndpoints");
                assert_eq!(
                    argin,
                    TangoAny::DevVarStringArray(strs(&[
                        "negotiation=1",
                        "device=test-alias",
                        "client_host=localhost",
                        "accept=giop+quic",
                        "accept=giop+iiop",
                    ]))
                );
            },
        ));
        let reply = db
            .import_device_endpoints("test-alias", &["giop+quic", "giop+iiop"])
            .await
            .unwrap();
        assert_eq!(reply.device, "sys/test/1");
        assert!(reply.exported);
        assert_eq!(reply.pid, 42);
        assert_eq!(reply.endpoints, strs(&[first, last]));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn export_device_endpoints_sends_the_ordered_offer_and_separate_ior() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(check_argin_then_reply(
            listener,
            TangoAny::DevVoid,
            |command, argin| {
                assert_eq!(command, "DbExportDeviceEndpoints");
                assert_eq!(
                    argin,
                    TangoAny::DevVarStringArray(strs(&[
                        "negotiation=1",
                        "device=sys/tg_test/1",
                        "host=localhost",
                        "pid=42",
                        "version=5",
                        "ior=IOR:abcd",
                        "endpoint=mock://local/test?scope=host",
                        "endpoint=giop+quic://localhost:45001?v=1&scope=host&key=a2V5",
                    ]))
                );
            },
        ));

        let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
        db.export_device_endpoints(
            "sys/tg_test/1",
            "IOR:abcd",
            "localhost",
            "42",
            "5",
            &strs(&[
                "mock://local/test?scope=host",
                "giop+quic://localhost:45001?v=1&scope=host&key=a2V5",
            ]),
        )
        .await
        .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn unexport_device_sends_a_scalar_name_and_requires_a_void_reply() {
        for reply in [TangoAny::DevVoid, TangoAny::DevVarStringArray(Vec::new())] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(check_argin_then_reply(
                listener,
                reply.clone(),
                |command, argin| {
                    assert_eq!(command, "DbUnExportDevice");
                    assert_eq!(argin, TangoAny::DevString("sys/tg_test/1".to_string()));
                },
            ));

            let db = Database::from_corbaloc("127.0.0.1", port).unwrap();
            let result = db.unexport_device("sys/tg_test/1").await;
            if reply == TangoAny::DevVoid {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(DbError::UnexpectedReply(got)) if got == reply));
            }
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn device_class_list_sends_a_scalar_server_name_and_decodes_pairs() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let db =
            Database::from_corbaloc("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let server = tokio::spawn(check_argin_then_reply(
            listener,
            TangoAny::DevVarStringArray(strs(&["dserver/test/1", "DServer", "sys/test/1", "Test"])),
            |command, argin| {
                assert_eq!(command, "DbGetDeviceClassList");
                assert_eq!(argin, TangoAny::DevString("Test/1".into()));
            },
        ));
        assert_eq!(
            db.device_class_list("Test/1").await.unwrap(),
            [
                ("dserver/test/1".into(), "DServer".into()),
                ("sys/test/1".into(), "Test".into())
            ]
        );
        server.await.unwrap();
    }

    #[test]
    fn device_class_list_rejects_bad_carriers_and_incomplete_pairs() {
        assert!(matches!(
            parse_device_class_list(TangoAny::DevVoid),
            Err(DbError::UnexpectedReply(_))
        ));
        for entries in [
            ["sys/test/1"].as_slice(),
            &["sys/test/1", ""],
            &["", "Test"],
        ] {
            assert!(matches!(
                parse_device_class_list(TangoAny::DevVarStringArray(strs(entries))),
                Err(DbError::MalformedReply(_))
            ));
        }
    }

    #[tokio::test]
    async fn unexport_server_sends_a_scalar_server_name_and_requires_a_void_reply() {
        for reply in [TangoAny::DevVoid, TangoAny::DevVarStringArray(Vec::new())] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let db = Database::from_corbaloc("127.0.0.1", listener.local_addr().unwrap().port())
                .unwrap();
            let server = tokio::spawn(check_argin_then_reply(
                listener,
                reply.clone(),
                |command, argin| {
                    assert_eq!(command, "DbUnExportServer");
                    assert_eq!(argin, TangoAny::DevString("Test/1".into()));
                },
            ));
            let result = db.unexport_server("Test/1").await;
            if reply == TangoAny::DevVoid {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(DbError::UnexpectedReply(got)) if got == reply));
            }
            server.await.unwrap();
        }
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
