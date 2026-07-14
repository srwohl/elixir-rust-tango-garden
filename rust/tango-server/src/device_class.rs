use std::collections::HashMap;

use tango_types::generated::{DevFailed, TangoAny};

use crate::device::DeviceImpl;

pub struct CommandSpec<D: DeviceImpl> {
    pub execute: Box<dyn Fn(&mut D, TangoAny) -> Result<TangoAny, DevFailed> + Send + Sync + 'static>,
    pub is_allowed: Box<dyn Fn(&D) -> bool + Send + Sync>,
}

impl <D: DeviceImpl> CommandSpec<D> {
    pub fn new(
        execute: impl Fn(&mut D, TangoAny) -> Result<TangoAny, DevFailed> + Send + Sync +'static
    ) -> Self {
        Self {
            execute: Box::new(execute),
            is_allowed: Box::new(|_| true),
        }
    }
}

#[derive(Default)]
pub struct DeviceClassSpec<D: DeviceImpl> {
    pub commands: HashMap<String, CommandSpec<D>>,
}

impl <D: DeviceImpl> DeviceClassSpec<D> {
    pub fn new() -> Self {
        Self {
            commands: HashMap::new(),
        }        
    }

    pub fn command(mut self, name: impl Into<String>, spec: CommandSpec<D>) -> Self {
        self.commands.insert(name.into(), spec);
        self
    }
}