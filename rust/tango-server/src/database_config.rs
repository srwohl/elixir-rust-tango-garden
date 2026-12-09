//! Load startup settings using standard Tango Database commands before starting workers.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use tango_client::{Database, DbProperties};
use tango_types::canonical::AttributeConfig;
use tango_types::generated::DevFailed;
use tokio::runtime::Handle;
use tokio::time::{timeout_at, Instant};

use crate::device::DeviceConfiguration;
use crate::dispatch::dev_failed;
use crate::publication::{preflight, rpc};
use crate::runner::{DeviceConfigurations, ServerError};

pub(crate) struct ConfigurationRequest {
    pub(crate) devices: Vec<String>,
    pub(crate) properties: Vec<String>,
    pub(crate) attributes: Vec<String>,
    pub(crate) memorized: Vec<String>,
}

const MEMORIZED_VALUE: &str = "__value";
const PERSIST_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) struct DeviceDatabase {
    device: String,
    db: Arc<Database>,
    executor: Handle,
    pub(crate) saved: HashMap<String, Vec<String>>,
}

impl DeviceDatabase {
    pub(crate) fn persist(&mut self, name: &str, value: String) -> Result<(), DevFailed> {
        let values = vec![value];
        self.put(HashMap::from([(
            name.to_owned(), HashMap::from([(MEMORIZED_VALUE.to_owned(), values.clone())]),
        )])).map_err(|detail| dev_failed("API_MemorizedWriteFailed", format!(
            "Setter accepted {}/{name}, but the Database did not confirm the memorized setpoint: {detail}", self.device
        )))?;
        self.saved.insert(name.to_owned(), values);
        Ok(())
    }

    pub(crate) fn persist_config(
        &self,
        attributes: HashMap<String, DbProperties>,
    ) -> Result<(), DevFailed> {
        if attributes.is_empty() {
            return Ok(());
        }
        self.put(attributes).map_err(|detail| {
            dev_failed(
                "API_AttrConfig",
                format!(
                    "Database did not confirm configuration for {}: {detail}",
                    self.device
                ),
            )
        })
    }

    fn put(&self, attrs: HashMap<String, DbProperties>) -> Result<(), String> {
        let db = self.db.clone();
        let device = self.device.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let deadline = Instant::now() + PERSIST_TIMEOUT;
        let task = self.executor.spawn(async move {
            let result =
                timeout_at(deadline, db.put_device_attribute_property(&device, &attrs)).await;
            let _ = send.send(result);
        });
        // Serialize persistence with this device's calls, without doing I/O on
        // the worker. Bound the thread wait too: a dropping embedded caller
        // might have stopped driving its Tokio runtime already.
        match receive.recv_timeout(PERSIST_TIMEOUT) {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(error))) => Err(format!("{error:?}")),
            Ok(Err(_)) => Err("Database deadline exceeded".into()),
            Err(error) => {
                task.abort();
                Err(error.to_string())
            }
        }
    }
}

/// Return overrides keyed by the exact authored device name.
pub(crate) async fn load<'a>(
    addr: SocketAddr,
    server: &str,
    requests: impl IntoIterator<Item = &'a ConfigurationRequest>,
) -> Result<DeviceConfigurations, ServerError> {
    let db = Arc::new(
        Database::from_corbaloc(&addr.ip().to_string(), addr.port())
            .map_err(|error| ServerError::Database(format!("connect to {addr}: {error:?}")))?,
    );
    let executor = Handle::current();
    let mut resolved = HashMap::new();
    for request in requests {
        let properties: Vec<_> = request.properties.iter().map(String::as_str).collect();
        let attributes: Vec<_> = request.attributes.iter().map(String::as_str).collect();
        if properties.is_empty() && attributes.is_empty() {
            continue;
        }
        // Devices in one authored class share the requested fields. Use their
        // actual Database class name (not the Rust type or executable name).
        let mut class_values = HashMap::new();
        for name in &request.devices {
            let info = preflight(&db, server, name, false).await?;
            let class = &info.class;
            if !class_values.contains_key(class) {
                class_values.insert(
                    class.clone(),
                    read_class(&db, class, &properties, &attributes).await?,
                );
            }
            let (class_props, class_attrs) = &class_values[class];
            let mut config = DeviceConfiguration::default();
            if !properties.is_empty() {
                let device = rpc(
                    "DbGetDeviceProperty",
                    name,
                    db.get_device_property(name, &properties),
                )
                .await?;
                check_owner("DbGetDeviceProperty", name, &device.device)?;
                for key in &properties {
                    if let Some(value) =
                        lookup(&device.properties, key).or_else(|| lookup(class_props, key))
                    {
                        config.properties.set(key, value.clone());
                    }
                }
            }
            if !attributes.is_empty() {
                let device = rpc(
                    "DbGetDeviceAttributeProperty2",
                    name,
                    db.get_device_attribute_property(name, &attributes),
                )
                .await?;
                check_owner("DbGetDeviceAttributeProperty2", name, &device.device)?;
                let saved = request
                    .memorized
                    .iter()
                    .filter_map(|attr| {
                        let props = lookup(&device.attributes, attr)?;
                        Some((attr.clone(), props.get(MEMORIZED_VALUE)?.clone()))
                    })
                    .collect();
                config.database = Some(DeviceDatabase {
                    device: name.clone(),
                    db: db.clone(),
                    executor: executor.clone(),
                    saved,
                });
                for attribute in &attributes {
                    let mut merged = DbProperties::new();
                    for source in [class_attrs, &device.attributes] {
                        if let Some(values) = lookup(source, attribute) {
                            merged.extend(
                                values
                                    .iter()
                                    .filter(|(key, v)| {
                                        !key.eq_ignore_ascii_case(MEMORIZED_VALUE) && !v.is_empty()
                                    })
                                    .map(|(key, value)| (key.to_ascii_lowercase(), value.clone())),
                            );
                        }
                    }
                    if !merged.is_empty() {
                        config.attributes.insert((*attribute).to_owned(), merged);
                    }
                }
            }
            resolved.insert(name.clone(), config);
        }
    }
    Ok(resolved)
}

async fn read_class(
    db: &Database,
    class: &str,
    properties: &[&str],
    attributes: &[&str],
) -> Result<(DbProperties, HashMap<String, DbProperties>), ServerError> {
    let props = if properties.is_empty() {
        DbProperties::new()
    } else {
        let reply = rpc(
            "DbGetClassProperty",
            class,
            db.get_class_property(class, properties),
        )
        .await?;
        check_owner("DbGetClassProperty", class, &reply.class)?;
        reply.properties
    };
    let attrs = if attributes.is_empty() {
        HashMap::new()
    } else {
        let reply = rpc(
            "DbGetClassAttributeProperty2",
            class,
            db.get_class_attribute_property(class, attributes),
        )
        .await?;
        check_owner("DbGetClassAttributeProperty2", class, &reply.class)?;
        reply.attributes
    };
    Ok((props, attrs))
}

fn lookup<'a, V>(values: &'a HashMap<String, V>, key: &str) -> Option<&'a V> {
    values.get(key).or_else(|| {
        values
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    })
}

fn check_owner(command: &str, expected: &str, actual: &str) -> Result<(), ServerError> {
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(ServerError::Database(format!(
            "{command} for {expected} returned properties for {actual:?}"
        )))
    }
}

pub(crate) fn apply_attribute_properties(config: &mut AttributeConfig, properties: &DbProperties) {
    let value = |key| {
        properties
            .get(key)
            .and_then(|values| match values.as_slice() {
                [value] => Some(value.clone()),
                // These metadata fields are single strings. Do not truncate a list.
                _ => None,
            })
    };
    macro_rules! fields {
        ($target:ident, $($field:ident => $key:literal),+ $(,)?) => {
            $(if let Some(value) = value($key) { $target.$field = value; })+
        };
    }
    fields!(config, label => "label", description => "description", unit => "unit",
        standard_unit => "standard_unit", display_unit => "display_unit", format => "format",
        min_value => "min_value", max_value => "max_value");
    // Older attribute config carriers use these two fields directly.
    if let Some(value) = value("min_alarm") {
        config.min_alarm = Some(value);
    }
    if let Some(value) = value("max_alarm") {
        config.max_alarm = Some(value);
    }
    if let Some(alarm) = &mut config.att_alarm {
        fields!(alarm, min_alarm => "min_alarm", max_alarm => "max_alarm", min_warning => "min_warning",
            max_warning => "max_warning", delta_t => "delta_t", delta_val => "delta_val");
    }
    if let Some(events) = &mut config.event_prop {
        let change = &mut events.ch_event;
        fields!(change, abs_change => "abs_change", rel_change => "rel_change");
        let periodic = &mut events.per_event;
        fields!(periodic, period => "event_period");
        let archive = &mut events.arch_event;
        fields!(archive, abs_change => "archive_abs_change", rel_change => "archive_rel_change", period => "archive_period");
    }
}

/// Validate a client edit and collect only the supported fields that changed.
/// Legacy carriers omit newer fields; omission does not reset them.
pub(crate) fn config_changes(
    current: &AttributeConfig,
    requested: &AttributeConfig,
) -> Result<DbProperties, DevFailed> {
    let reject = |field| {
        dev_failed(
            "API_AttrConfig",
            format!("Attribute {} cannot change {field}", current.name),
        )
    };
    macro_rules! immutable {
        ($($field:ident),+) => { $(if current.$field != requested.$field { return Err(reject(stringify!($field))); })+ };
    }
    macro_rules! immutable_if_present {
        ($($field:ident),+) => { $(if requested.$field.is_some() && current.$field != requested.$field { return Err(reject(stringify!($field))); })+ };
    }
    immutable!(
        writable,
        data_format,
        data_type,
        max_dim_x,
        max_dim_y,
        writable_attr_name,
        extensions
    );
    immutable_if_present!(
        level,
        sys_extensions,
        memorized,
        mem_init,
        root_attr_name,
        enum_labels
    );
    let mut changes = DbProperties::new();
    let mut set = |key: &str, old: &str, new: &str| {
        if old != new {
            changes.insert(key.to_owned(), vec![new.to_owned()]);
        }
    };
    macro_rules! compare {
        ($prev:ident, $next:ident, $($field:ident => $key:literal),+ $(,)?) => { $(set($key, &$prev.$field, &$next.$field);)+ };
    }
    compare!(current, requested, label => "label", description => "description", unit => "unit",
        standard_unit => "standard_unit", display_unit => "display_unit", format => "format",
        min_value => "min_value", max_value => "max_value");
    if let (Some(old), Some(new)) = (&current.att_alarm, &requested.att_alarm) {
        if old.extensions != new.extensions {
            return Err(reject("alarm extensions"));
        }
        compare!(old, new, min_alarm => "min_alarm", max_alarm => "max_alarm", min_warning => "min_warning",
            max_warning => "max_warning", delta_t => "delta_t", delta_val => "delta_val");
    } else {
        for (key, old, new) in [
            ("min_alarm", &current.min_alarm, &requested.min_alarm),
            ("max_alarm", &current.max_alarm, &requested.max_alarm),
        ] {
            if let Some(new) = new {
                set(key, old.as_deref().unwrap_or("Not specified"), new);
            }
        }
    }
    if let (Some(old), Some(new)) = (&current.event_prop, &requested.event_prop) {
        if old.ch_event.extensions != new.ch_event.extensions
            || old.per_event.extensions != new.per_event.extensions
            || old.arch_event.extensions != new.arch_event.extensions
        {
            return Err(reject("event extensions"));
        }
        let (a, b) = (&old.ch_event, &new.ch_event);
        compare!(a, b, abs_change => "abs_change", rel_change => "rel_change");
        set("event_period", &old.per_event.period, &new.per_event.period);
        let (a, b) = (&old.arch_event, &new.arch_event);
        compare!(a, b, abs_change => "archive_abs_change", rel_change => "archive_rel_change", period => "archive_period");
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attribute::{AttributeSpec, TypedAttribute};
    use crate::device::DeviceImpl;
    use tango_types::generated::AttrDataFormat;

    struct Device;
    impl DeviceImpl for Device {}

    #[test]
    fn overlays_metadata_without_overriding_the_authored_shape_or_type() {
        let attr: AttributeSpec<Device> = TypedAttribute::scalar(|_: &mut Device| 2_i32).into();
        let mut config = attr.config("count");
        let properties = HashMap::from([
            ("min_alarm".into(), vec!["2".into()]),
            ("event_period".into(), vec!["250".into()]),
            ("data_type".into(), vec!["8".into()]),
            ("max_dim_x".into(), vec!["20".into()]),
            ("label".into(), vec!["a".into(), "b".into()]),
        ]);
        apply_attribute_properties(&mut config, &properties);
        assert_eq!(config.data_type, 3);
        assert_eq!(config.data_format, AttrDataFormat::SCALAR);
        assert_eq!(config.max_dim_x, 1);
        assert_eq!(config.label, "count");
        assert_eq!(config.min_alarm.as_deref(), Some("2"));
        assert_eq!(config.att_alarm.unwrap().min_alarm, "2");
        assert_eq!(config.event_prop.unwrap().per_event.period, "250");
    }
}
