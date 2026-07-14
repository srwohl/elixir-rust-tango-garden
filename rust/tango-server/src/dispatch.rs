use std::sync::{Arc, Mutex};

use tango_server_api::server::{Device, Device_2, Device_3, Device_4, Device_5, Device_6};
use tango_types::generated::{ClntIdent, DevError, DevFailed, DevSource, DevState, ErrSeverity, TangoAny};

use crate::device::{DeviceImpl,DeviceState};
use crate::device_class::DeviceClassSpec;

pub  fn dispatch_command<D: DeviceImpl> (
    class: &DeviceClassSpec<D>,
    state: &mut DeviceState<D>,
    cmd: &str,
    argin: TangoAny,
) -> Result<TangoAny, DevFailed> {
    state.author.always_executed_hook()?;
    
    if let Some(spec) = class.commands.get(cmd) {
        if !(spec.is_allowed)(&state.author) {
            return Err(not_allowed(cmd));
        }
        return (spec.execute)(&mut state.author, argin);
    }

    let DeviceState { author, dynamic_commands } = state;
    let spec = dynamic_commands.get(cmd).ok_or_else(|| command_not_found(cmd))?;
    if !(spec.is_allowed)(author) {
        return Err(not_allowed(cmd));
    }
    (spec.execute)(author, argin)
}

fn command_not_found(cmd: &str) -> DevFailed {
    dev_failed("API_CommandNotFound", format!("Command {cmd} not found"))
}

fn not_allowed(cmd: &str) -> DevFailed {
    dev_failed(
        "API_CommandNotAllowed",
        format!("Command {cmd} not allowed in this device state"),
    )
}

fn dev_failed(reason: &str, desc: String) -> DevFailed {
    DevFailed { errors: vec![DevError {
        reason: reason.to_string(),
        severity: ErrSeverity::ERR,
        desc,
        origin: "dispatch_command".to_string(),
    }] }
}

pub struct DeviceInstance<D: DeviceImpl> {
    name: String,
    class: Arc<DeviceClassSpec<D>>,
    state: Mutex<DeviceState<D>>,
}

impl <D: DeviceImpl> DeviceInstance<D> {
    pub fn new(name: impl Into<String>, class: Arc<DeviceClassSpec<D>>, author: D) -> Self {
        Self {
            name: name.into(),
            class,
            state: Mutex::new(DeviceState::new(author)),
        }
    }
    fn command_inout(&self, cmd: &str, argin: TangoAny) -> Result<TangoAny, DevFailed> {
        let mut state = self.state.lock().unwrap();
        dispatch_command(&self.class, &mut state, cmd, argin)
    }
}

pub struct Conn<D: DeviceImpl>(pub Arc<Servent<D>>);

impl <D: DeviceImpl> Device for Conn<D> {
    fn _get_name(&mut self) -> Result<String, DevFailed> {
        Ok(sefl.0.name.clone())
    }

    fn _get_state(&mut self) -> Result<DevState, DevFailed> {
        let mut state = self.0.state.lock().unwrap();
        state.author.dev_state()
    }
    
    fn _get_status(&mut self) -> Result<String, DevFailed> {
        
    }
}