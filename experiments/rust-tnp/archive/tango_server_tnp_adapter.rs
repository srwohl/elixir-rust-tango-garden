//! TNP binding for the device runtime. The caller owns framing and transport;
//! run the synchronous device dispatch off an async I/O executor.

use tango_tnp::{
    CommandSupport, Fault, Frame, Invocation, Operation, Reply, Router, ServerAction, ServerSession,
};
use tango_types::generated::{DevFailed, TangoAny};

use crate::device_class::CommandSignature;
use crate::registry::DeviceRegistry;

pub struct Session {
    protocol: ServerSession,
    registry: DeviceRegistry,
}

impl Session {
    pub fn new(server: &str, registry: DeviceRegistry) -> Result<Self, Fault> {
        Ok(Self {
            protocol: ServerSession::new(server)?,
            registry,
        })
    }

    pub fn handle(&mut self, frame: &Frame<impl AsRef<[u8]>>) -> Frame {
        match self.prepare(frame) {
            ServerAction::Respond(frame) => frame,
            ServerAction::Invoke(invocation) => complete(&self.registry, invocation),
        }
    }

    pub(crate) fn prepare(&mut self, frame: &Frame<impl AsRef<[u8]>>) -> ServerAction {
        self.protocol.handle(frame, &self.registry)
    }
}

pub(crate) fn complete(registry: &DeviceRegistry, invocation: Invocation) -> Frame {
    let result = invoke(registry, &invocation);
    invocation.respond(result)
}

impl Router for DeviceRegistry {
    fn hosts(&self, canonical_name: &str) -> bool {
        self.by_name(canonical_name).is_some()
    }

    fn command_support(&self, target: &str, command: &str) -> CommandSupport {
        let Some(device) = self.by_name(target) else {
            return CommandSupport::Unknown;
        };
        match device.command_signature(command) {
            Ok(Some(CommandSignature::VOID_TO_LONG_ARRAY)) => CommandSupport::VoidToLongArray,
            Ok(_) => CommandSupport::Unsupported,
            Err(_) => CommandSupport::Unknown,
        }
    }
}

fn invoke(registry: &DeviceRegistry, invocation: &Invocation) -> Result<Reply, Fault> {
    let device = registry
        .by_name(invocation.target())
        .ok_or(Fault::DeviceNotHosted)?;
    match invocation.operation() {
        Operation::Ping => device.ping().map(|()| Reply::Empty).map_err(map_fault),
        Operation::GetName => Ok(Reply::Text(device.name().to_owned())),
        Operation::GetStatus => device.status().map(Reply::Text).map_err(map_fault),
        Operation::Command(command) => {
            match device
                .command_inout(command, TangoAny::DevVoid)
                .map_err(map_fault)?
            {
                TangoAny::DevVarLongArray(values) => match values.as_slice() {
                    [value] => Ok(Reply::Long(*value)),
                    _ => Err(Fault::Unsupported),
                },
                _ => Err(Fault::Unsupported),
            }
        }
    }
}

fn map_fault(fault: DevFailed) -> Fault {
    match fault.errors.into_iter().next().map(|error| error.reason) {
        Some(reason) if !reason.is_empty() => Fault::Application(reason),
        _ => Fault::DeviceError,
    }
}
