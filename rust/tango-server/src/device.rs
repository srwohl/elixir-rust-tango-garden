use std::collections::HashMap;
use std::str::FromStr;

use tango_types::generated::{DevFailed, DevState};

use crate::device_class::CommandSpec;
use crate::dispatch::dev_failed;

/// The device's resolved startup properties. An unset property is absent;
/// a configured value is a list of strings, as in the Tango Database.
#[derive(Default, Clone)]
pub struct DeviceProperties {
    values: HashMap<String, Vec<String>>,
}

impl DeviceProperties {
    /// Look up a declared property (ASCII case-insensitive).
    pub fn get(&self, name: &str) -> Option<&[String]> {
        self.values
            .get(&name.to_ascii_lowercase())
            .map(Vec::as_slice)
    }

    /// Parse a single-valued property, keeping unset and invalid distinct.
    pub fn parse<T: FromStr>(&self, name: &str) -> Result<Option<T>, DevFailed> {
        let Some(values) = self.get(name) else {
            return Ok(None);
        };
        let [value] = values else {
            return Err(dev_failed(
                "API_InvalidDeviceProperty",
                format!("Property {name} must have exactly one value"),
            ));
        };
        value.parse().map(Some).map_err(|_| {
            dev_failed(
                "API_InvalidDeviceProperty",
                format!(
                    "Property {name} is not a valid {}",
                    std::any::type_name::<T>()
                ),
            )
        })
    }

    pub(crate) fn set(&mut self, name: &str, values: Vec<String>) {
        let name = name.to_ascii_lowercase();
        if values.is_empty() {
            self.values.remove(&name);
        } else {
            self.values.insert(name, values);
        }
    }

    pub(crate) fn overlay(&mut self, other: Self) {
        self.values.extend(other.values);
    }
}

#[derive(Default)]
pub(crate) struct DeviceConfiguration {
    pub(crate) properties: DeviceProperties,
    #[cfg(feature = "runner")]
    pub(crate) attributes: HashMap<String, HashMap<String, Vec<String>>>,
    #[cfg(feature = "runner")]
    pub(crate) database: Option<crate::database_config::DeviceDatabase>,
    #[cfg(feature = "events")]
    pub(crate) events: Option<crate::polling::ManualPublisher>,
}

/// Resolved startup properties and framework resources for a device callback.
pub struct DeviceContext<'a> {
    pub(crate) properties: &'a DeviceProperties,
    #[cfg(feature = "events")]
    pub(crate) events: Option<&'a crate::EventPublisher>,
}

impl<'a> DeviceContext<'a> {
    pub(crate) fn without_events(properties: &'a DeviceProperties) -> Self {
        Self {
            properties,
            #[cfg(feature = "events")]
            events: None,
        }
    }

    pub fn properties(&self) -> &DeviceProperties {
        self.properties
    }

    /// Push one scalar measurement for an attribute declared with manual
    /// change events. This neither reads the attribute nor changes its setpoint.
    /// A runner without an event service ignores pushes. When a service is
    /// configured, an invalid name or type, a full queue, or a closed queue
    /// returns an error.
    #[cfg(feature = "events")]
    pub fn push_change_event<T: crate::attribute::PushScalar>(
        &self,
        attribute: &str,
        value: T,
    ) -> Result<(), DevFailed> {
        if let Some(events) = self.events {
            events.push_change(attribute, value)?;
        }
        Ok(())
    }

    /// Bind an owned publisher to a declared manual change attribute, or
    /// return `None` when the runner has no event service configured.
    #[cfg(feature = "events")]
    pub fn change_publisher<T: crate::attribute::PushScalar>(
        &self,
        event: crate::ChangeEvent<T>,
    ) -> Result<Option<crate::ChangePublisher<T>>, DevFailed> {
        self.events.map(|events| events.bind(event)).transpose()
    }
}

pub trait DeviceImpl: Send {
    /// Override this hook when initialization needs properties or framework
    /// resources. The default preserves existing initialization hooks.
    fn init_device_with_context(&mut self, context: &DeviceContext<'_>) -> Result<(), DevFailed> {
        #[cfg(feature = "events")]
        return self.init_device_with_events(context.properties(), context.events);
        #[cfg(not(feature = "events"))]
        self.init_device_with_properties(context.properties())
    }

    fn init_device(&mut self) -> Result<(), DevFailed> {
        Ok(())
    }

    /// Initialize with compiled defaults, then class and device Database overrides.
    /// New devices that need properties can use [`Self::init_device_with_context`].
    fn init_device_with_properties(
        &mut self,
        _properties: &DeviceProperties,
    ) -> Result<(), DevFailed> {
        self.init_device()
    }

    /// Compatibility hook for the unbound event publisher. New devices should
    /// use [`Self::init_device_with_context`] and [`DeviceContext::change_publisher`].
    #[cfg(feature = "events")]
    fn init_device_with_events(
        &mut self,
        properties: &DeviceProperties,
        _events: Option<&crate::EventPublisher>,
    ) -> Result<(), DevFailed> {
        self.init_device_with_properties(properties)
    }

    fn delete_device(&mut self) -> Result<(), DevFailed> {
        Ok(())
    }

    fn always_executed_hook(&mut self) -> Result<(), DevFailed> {
        Ok(())
    }

    fn read_attr_hardware(&mut self, _attr_indicies: &[usize]) -> Result<(), DevFailed> {
        Ok(())
    }

    fn write_attr_hardware(&mut self, _attr_indicies: &[usize]) -> Result<(), DevFailed> {
        Ok(())
    }

    fn dev_state(&mut self) -> Result<DevState, DevFailed> {
        Ok(DevState::ON)
    }

    fn dev_status(&mut self) -> Result<String, DevFailed> {
        Ok("This devis is in the ON state.".to_string())
    }

    fn signal_handler(&mut self, _signo: i32) {}
}

pub struct DeviceState<D: DeviceImpl> {
    pub author: D,
    pub dynamic_commands: HashMap<String, CommandSpec<D>>,
}

impl<D: DeviceImpl> DeviceState<D> {
    pub fn new(author: D) -> Self {
        Self {
            author,
            dynamic_commands: HashMap::new(),
        }
    }
}
