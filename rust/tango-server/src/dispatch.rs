//! Transport-neutral dispatch of typed Tango operations against one device.

use std::collections::HashMap;
use std::sync::Arc;

use tango_types::canonical::{Attribute, AttributeConfig};
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, DevError, DevFailed, DevState,
    ErrSeverity, MultiDevFailed, NamedDevError, TangoAny, TimeVal,
};

#[cfg(feature = "runner")]
use crate::attribute::Memorization;
#[cfg(feature = "runner")]
use crate::database_config::{apply_attribute_properties, config_changes, DeviceDatabase};
use crate::device::{
    DeviceConfiguration, DeviceContext, DeviceImpl, DeviceProperties, DeviceState,
};
use crate::device_class::{command_type, CommandSignature, CommandSpec, DeviceClassSpec};

pub fn dispatch_command<D: DeviceImpl>(
    class: &DeviceClassSpec<D>,
    state: &mut DeviceState<D>,
    cmd: &str,
    argin: TangoAny,
) -> Result<TangoAny, DevFailed> {
    let properties = class.default_properties();
    dispatch_command_with_context(
        class,
        state,
        cmd,
        argin,
        &DeviceContext::without_events(&properties),
    )
}

fn dispatch_command_with_context<D: DeviceImpl>(
    class: &DeviceClassSpec<D>,
    state: &mut DeviceState<D>,
    cmd: &str,
    argin: TangoAny,
    context: &DeviceContext<'_>,
) -> Result<TangoAny, DevFailed> {
    if let Some((built_in, signature)) = built_in(cmd) {
        check_command_type(cmd, "input", signature.in_type, &argin)?;
        return match built_in {
            BuiltIn::Init => Err(dev_failed(
                "API_NotSupportedFeature",
                "Remote Init is not implemented",
            )),
            BuiltIn::State => {
                state.author.always_executed_hook()?;
                state
                    .author
                    .dev_state()
                    .map(|state| TangoAny::DevState(state as u32))
            }
            BuiltIn::Status => {
                state.author.always_executed_hook()?;
                state.author.dev_status().map(TangoAny::DevString)
            }
        };
    }

    let DeviceState {
        author,
        dynamic_commands,
    } = state;
    let spec = find_command(class, dynamic_commands, cmd)?;
    if let Some(signature) = spec.signature {
        check_command_type(cmd, "input", signature.in_type, &argin)?;
    }
    author.always_executed_hook()?;
    if !(spec.is_allowed)(author) {
        return Err(dev_failed(
            "API_CommandNotAllowed",
            format!("Command {cmd} not allowed in this device state"),
        ));
    }
    let output = spec.execute_with_context(author, argin, context)?;
    if let Some(signature) = spec.signature {
        check_command_type(cmd, "output", signature.out_type, &output)?;
    }
    Ok(output)
}

pub(crate) fn command_not_found(cmd: &str) -> DevFailed {
    dev_failed("API_CommandNotFound", format!("Command {cmd} not found"))
}

pub(crate) fn builtin_signature(cmd: &str) -> Option<CommandSignature> {
    built_in(cmd).map(|(_, signature)| signature)
}

fn find_command<'a, D: DeviceImpl>(
    class: &'a DeviceClassSpec<D>,
    dynamic_commands: &'a std::collections::HashMap<String, CommandSpec<D>>,
    cmd: &str,
) -> Result<&'a CommandSpec<D>, DevFailed> {
    class
        .commands
        .get(cmd)
        .or_else(|| dynamic_commands.get(cmd))
        .ok_or_else(|| command_not_found(cmd))
}

enum BuiltIn {
    Init,
    State,
    Status,
}

fn built_in(name: &str) -> Option<(BuiltIn, CommandSignature)> {
    let (built_in, out_type) = if name.eq_ignore_ascii_case("Init") {
        (BuiltIn::Init, 0)
    } else if name.eq_ignore_ascii_case("State") {
        (BuiltIn::State, 19)
    } else if name.eq_ignore_ascii_case("Status") {
        (BuiltIn::Status, 8)
    } else {
        return None;
    };
    Some((
        built_in,
        CommandSignature {
            in_type: 0,
            out_type,
        },
    ))
}

pub(crate) fn dev_failed(reason: &str, desc: impl Into<String>) -> DevFailed {
    DevFailed {
        errors: vec![DevError {
            reason: reason.into(),
            severity: ErrSeverity::ERR,
            desc: desc.into(),
            origin: "tango-server runtime".into(),
        }],
    }
}

fn check_command_type(
    command: &str,
    direction: &str,
    expected: i32,
    value: &TangoAny,
) -> Result<(), DevFailed> {
    // Tango CmdArgType, not CORBA TCKind. ConstDevString has the same wire
    // carrier as DevString.
    let actual = command_type(value);
    if expected == actual || (expected == 20 && actual == 8) {
        Ok(())
    } else {
        Err(dev_failed(
            "API_IncompatibleCmdArgumentType",
            format!("Command {command} {direction} has Tango type {actual}; expected {expected}"),
        ))
    }
}

pub(crate) enum WriteItem {
    Value(Attribute),
    /// A valid wire carrier whose value could not be lifted into Tango's attribute model.
    Invalid(String, DevFailed),
}

pub(crate) enum BatchWriteError {
    Request(DevFailed),
    Items(MultiDevFailed),
}

impl From<DevFailed> for BatchWriteError {
    fn from(error: DevFailed) -> Self {
        Self::Request(error)
    }
}

pub(crate) fn read_batch(
    device: &mut dyn RuntimeDevice,
    names: Vec<String>,
    per_item: bool,
) -> Result<Vec<Attribute>, DevFailed> {
    names
        .into_iter()
        .map(|name| {
            match if per_item {
                // IDL 3 and later have both read and write dimensions. The base
                // carrier has only one pair, so keep its payload measurement-only.
                device.read_attribute_with_setpoint(&name)
            } else {
                device.read_attribute(&name)
            } {
                Err(error) if per_item => {
                    let data_type = device
                        .read_attribute_config(&name)
                        .map_or(0, |cfg| cfg.data_type);
                    let empty = AttributeDim { dim_x: 0, dim_y: 0 };
                    Ok(Attribute {
                        name,
                        value: AttrValUnion::ATT_NO_DATA(false),
                        quality: AttrQuality::ATTR_INVALID,
                        time: TimeVal {
                            tv_sec: 0,
                            tv_usec: 0,
                            tv_nsec: 0,
                        },
                        r_dim: empty.clone(),
                        w_dim: empty,
                        err_list: error.errors,
                        data_format: Some(AttrDataFormat::FMT_UNKNOWN),
                        data_type: Some(data_type),
                    })
                }
                result => result,
            }
        })
        .collect()
}

pub(crate) fn write_batch(
    device: &mut dyn RuntimeDevice,
    writes: Vec<WriteItem>,
    per_item: bool,
) -> Result<(), BatchWriteError> {
    let mut errors = Vec::new();
    for (index, item) in writes.into_iter().enumerate() {
        let (name, error) = match item {
            WriteItem::Value(value) => match device.write_attribute(&value) {
                Ok(()) => continue,
                Err(error) => (value.name, error),
            },
            WriteItem::Invalid(name, error) => (name, error),
        };
        if !per_item {
            return Err(error.into());
        }
        errors.push(NamedDevError {
            name,
            // All wire requests fit within the server's GIOP message bound.
            index_in_call: index as i32,
            err_list: error.errors,
        });
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(BatchWriteError::Items(MultiDevFailed { errors }))
    }
}

pub(crate) trait RuntimeDevice: Send {
    fn init(&mut self) -> Result<(), DevFailed>;
    fn delete(&mut self) -> Result<(), DevFailed>;
    fn state(&mut self) -> Result<DevState, DevFailed>;
    fn status(&mut self) -> Result<String, DevFailed>;

    fn command(&mut self, name: &str, input: TangoAny) -> Result<TangoAny, DevFailed>;
    fn before_attribute_request(&mut self) -> Result<(), DevFailed>;
    fn read_attribute(&mut self, name: &str) -> Result<Attribute, DevFailed>;
    fn read_attribute_with_setpoint(&mut self, name: &str) -> Result<Attribute, DevFailed>;
    fn read_attribute_config(&self, name: &str) -> Result<AttributeConfig, DevFailed>;
    fn write_attribute(&mut self, value: &Attribute) -> Result<(), DevFailed>;
    fn set_attribute_configs(&mut self, values: Vec<AttributeConfig>) -> Result<(), DevFailed>;
    fn lease(&mut self) -> &mut crate::locking::DeviceLock;
    fn restart(&mut self) -> Result<(), DevFailed> {
        self.lease().check()?;
        self.delete()?;
        self.init()
    }
}

struct Setpoint {
    value: AttrValUnion,
    dim: AttributeDim,
}

struct DeviceResources {
    properties: DeviceProperties,
    #[cfg(feature = "events")]
    publisher: Option<crate::EventPublisher>,
}

impl DeviceResources {
    fn context(&self) -> DeviceContext<'_> {
        DeviceContext {
            properties: &self.properties,
            #[cfg(feature = "events")]
            events: self.publisher.as_ref(),
        }
    }
}

pub(crate) struct DeviceInstance<D: DeviceImpl> {
    class: Arc<DeviceClassSpec<D>>,
    state: DeviceState<D>,
    resources: DeviceResources,
    initialized: bool,
    lease: crate::locking::DeviceLock,
    setpoints: HashMap<String, Setpoint>,
    #[cfg(feature = "runner")]
    attribute_config: HashMap<String, AttributeConfig>,
    #[cfg(feature = "runner")]
    database: Option<DeviceDatabase>,
}

impl<D: DeviceImpl> DeviceInstance<D> {
    pub(crate) fn new(
        class: Arc<DeviceClassSpec<D>>,
        author: D,
        configuration: DeviceConfiguration,
        #[cfg(feature = "events")] publisher: Option<crate::EventPublisher>,
    ) -> Self {
        let mut properties = class.default_properties();
        properties.overlay(configuration.properties);
        #[cfg(feature = "runner")]
        let attribute_config = configuration
            .attributes
            .into_iter()
            .filter_map(|(name, values)| {
                let mut config = class.attributes.get(&name)?.config(&name);
                crate::database_config::apply_attribute_properties(&mut config, &values);
                Some((name, config))
            })
            .collect();
        Self {
            class,
            state: DeviceState::new(author),
            resources: DeviceResources {
                properties,
                #[cfg(feature = "events")]
                publisher,
            },
            initialized: false,
            lease: Default::default(),
            setpoints: HashMap::new(),
            #[cfg(feature = "runner")]
            attribute_config,
            #[cfg(feature = "runner")]
            database: configuration.database,
        }
    }

    fn validate_memorized(&self) -> Result<(), DevFailed> {
        #[cfg(feature = "runner")]
        let has_database = self.database.is_some();
        #[cfg(not(feature = "runner"))]
        let has_database = false;
        for (name, attr) in &self.class.attributes {
            if attr.memorization().is_some() && (!attr.is_writable() || !has_database) {
                return Err(dev_failed("API_InvalidMemorizedAttribute", format!(
                    "Memorized attribute {name} requires a writable scalar and a configured Database"
                )));
            }
        }
        Ok(())
    }

    #[cfg(feature = "runner")]
    fn decode_saved(&self) -> Result<Vec<(Attribute, Memorization)>, DevFailed> {
        let Some(memorized) = &self.database else {
            return Ok(vec![]);
        };
        let mut saved: Vec<_> = memorized.saved.iter().collect();
        saved.sort_unstable_by_key(|(name, _)| *name);
        saved
            .into_iter()
            .map(|(name, values)| {
                let spec = &self.class.attributes[name];
                let [value] = values.as_slice() else {
                    return Err(dev_failed(
                        "API_BadMemorizedValue",
                        format!("Expected one Tango __value for {name}"),
                    ));
                };
                Ok((
                    spec.decode_memorized(name, value)?,
                    spec.memorization()
                        .expect("only memorized attributes load __value"),
                ))
            })
            .collect()
    }

    #[cfg(feature = "runner")]
    fn apply_saved(&mut self, saved: Vec<(Attribute, Memorization)>) -> Result<(), DevFailed> {
        for (input, mode) in saved {
            let dim = match mode {
                Memorization::Restore => self.class.attributes[&input.name]
                    .write_with_context(&input, &mut self.state.author, &self.resources.context())
                    .map_err(|error| {
                        let mut failure = dev_failed(
                            "API_MemorizedRestoreFailed",
                            format!(
                                "Could not apply stored setpoint for {} at startup",
                                input.name
                            ),
                        );
                        failure.errors.extend(error.errors);
                        failure
                    })?,
                Memorization::SetpointOnly => input.w_dim,
            };
            self.setpoints.insert(
                input.name,
                Setpoint {
                    value: input.value,
                    dim,
                },
            );
        }
        Ok(())
    }

    fn require_initialized(&self) -> Result<(), DevFailed> {
        if self.initialized {
            Ok(())
        } else {
            Err(dev_failed(
                "API_DeviceNotAvailable",
                "Device initialization failed; retry Init or DevRestart",
            ))
        }
    }

    fn attr_not_found(name: &str) -> DevFailed {
        dev_failed("API_AttrNotFound", format!("Attribute {name} not found"))
    }
}

impl<D: DeviceImpl> RuntimeDevice for DeviceInstance<D> {
    fn init(&mut self) -> Result<(), DevFailed> {
        self.setpoints.clear();
        self.validate_memorized()?;
        #[cfg(feature = "runner")]
        let saved = self.decode_saved()?;
        self.state
            .author
            .init_device_with_context(&self.resources.context())?;
        #[cfg(feature = "runner")]
        if let Err(mut failure) = self.apply_saved(saved) {
            // This instance completed author initialization, but the worker
            // will only delete earlier instances when this one fails to start.
            if let Err(cleanup) = self.state.author.delete_device() {
                failure.errors.extend(cleanup.errors);
            }
            return Err(failure);
        }
        self.initialized = true;
        Ok(())
    }

    fn delete(&mut self) -> Result<(), DevFailed> {
        if std::mem::take(&mut self.initialized) {
            self.state.author.delete_device()?;
        }
        Ok(())
    }

    fn state(&mut self) -> Result<DevState, DevFailed> {
        if self.initialized {
            self.state.author.dev_state()
        } else {
            Ok(DevState::FAULT)
        }
    }

    fn status(&mut self) -> Result<String, DevFailed> {
        if self.initialized {
            self.state.author.dev_status()
        } else {
            Ok("Device initialization failed; retry Init or DevRestart".into())
        }
    }

    fn command(&mut self, name: &str, input: TangoAny) -> Result<TangoAny, DevFailed> {
        if name.eq_ignore_ascii_case("Init") {
            check_command_type(name, "input", 0, &input)?;
            return self.restart().map(|()| TangoAny::DevVoid);
        }
        if !self.initialized {
            if name.eq_ignore_ascii_case("State") {
                return self.state().map(|state| TangoAny::DevState(state as u32));
            }
            if name.eq_ignore_ascii_case("Status") {
                return self.status().map(TangoAny::DevString);
            }
            self.require_initialized()?;
        }
        if !name.eq_ignore_ascii_case("State") && !name.eq_ignore_ascii_case("Status") {
            self.lease.check()?;
        }
        dispatch_command_with_context(
            &self.class,
            &mut self.state,
            name,
            input,
            &self.resources.context(),
        )
    }

    fn lease(&mut self) -> &mut crate::locking::DeviceLock {
        &mut self.lease
    }

    fn before_attribute_request(&mut self) -> Result<(), DevFailed> {
        self.require_initialized()?;
        self.state.author.always_executed_hook()
    }

    fn read_attribute(&mut self, name: &str) -> Result<Attribute, DevFailed> {
        let attr = self
            .class
            .attributes
            .get(name)
            .ok_or_else(|| Self::attr_not_found(name))?;
        attr.read(name, &mut self.state.author)
    }

    fn read_attribute_with_setpoint(&mut self, name: &str) -> Result<Attribute, DevFailed> {
        let mut read = self.read_attribute(name)?;
        if let Some(setpoint) = self.setpoints.get(name) {
            self.class.attributes[name].append_setpoint(&mut read, &setpoint.value, &setpoint.dim);
        }
        Ok(read)
    }

    fn read_attribute_config(&self, name: &str) -> Result<AttributeConfig, DevFailed> {
        #[cfg(feature = "runner")]
        if let Some(config) = self.attribute_config.get(name) {
            return Ok(config.clone());
        }
        let attr = self
            .class
            .attributes
            .get(name)
            .ok_or_else(|| Self::attr_not_found(name))?;
        Ok(attr.config(name))
    }

    fn write_attribute(&mut self, value: &Attribute) -> Result<(), DevFailed> {
        self.lease.check()?;
        let attr = self
            .class
            .attributes
            .get(&value.name)
            .ok_or_else(|| Self::attr_not_found(&value.name))?;
        #[cfg(feature = "runner")]
        let persistence = match attr.memorization() {
            Some(_) => Some(attr.encode_memorized(value)?),
            None => None,
        };
        let dim =
            attr.write_with_context(value, &mut self.state.author, &self.resources.context())?;
        self.setpoints.insert(
            value.name.clone(),
            Setpoint {
                value: value.value.clone(),
                dim,
            },
        );
        // The hardware callback has already succeeded. Keep the actual
        // accepted setpoint even if the Database cannot confirm persistence.
        #[cfg(feature = "runner")]
        if let Some(text) = persistence {
            self.database
                .as_mut()
                .expect("validated at startup")
                .persist(&value.name, text)?;
        }
        Ok(())
    }

    fn set_attribute_configs(&mut self, values: Vec<AttributeConfig>) -> Result<(), DevFailed> {
        #[cfg(not(feature = "runner"))]
        {
            let _ = values;
            return Err(dev_failed(
                "API_NotSupportedFeature",
                "Live configuration requires the runner",
            ));
        }
        #[cfg(feature = "runner")]
        {
            self.require_initialized()?;
            self.lease.check()?;
            let mut updates = HashMap::new();
            let mut properties = HashMap::new();
            for value in values {
                let mut current = self.read_attribute_config(&value.name)?;
                if updates.contains_key(&current.name) {
                    return Err(dev_failed(
                        "API_AttrConfig",
                        format!("Duplicate attribute {} in config request", current.name),
                    ));
                }
                let changes = config_changes(&current, &value)?;
                if !changes.is_empty() {
                    apply_attribute_properties(&mut current, &changes);
                    properties.insert(current.name.clone(), changes);
                }
                updates.insert(current.name.clone(), current);
            }
            if let Some(db) = &self.database {
                db.persist_config(properties)?;
            }
            self.attribute_config.extend(updates);
            Ok(())
        }
    }
}
