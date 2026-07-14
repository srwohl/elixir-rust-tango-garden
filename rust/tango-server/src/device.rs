use std::collections::HashMap;

use tango_types::generated::{DevFailed, DevState};

use crate::device_class::CommandSpec;

pub trait  DeviceImpl: Send {
    fn init_device(&mut self) -> Result<(), DevFailed> {
        Ok(())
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

impl <D: DeviceImpl> DeviceState<D> {
    pub fn new(author: D) -> Self {
        Self {
            author,
            dynamic_commands: HashMap::new(),
        }
    }
    
}