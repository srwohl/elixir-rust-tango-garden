use crate::payload::{
    check_settings, decode_record, decode_request, encode_record, encode_reply, field, identity,
    MAX_FRAME_TEXT, SETTINGS,
};
use crate::{Fault, Frame, Kind, Operation, Reply};

/// Classify a command from its declared Tango input and output types, not by
/// invoking it and inspecting the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandSupport {
    Unknown,
    Unsupported,
    VoidToLongArray,
}

/// Read-only access to the runtime's device and command metadata. These
/// methods must not call device handlers or resolve aliases.
pub trait Router {
    fn hosts(&self, canonical_name: &str) -> bool;
    fn command_support(&self, target: &str, command: &str) -> CommandSupport;
}

#[derive(Debug)]
pub enum ServerAction {
    Respond(Frame),
    Invoke(Invocation),
}

/// Validated work for the runtime, with the information to encode exactly one
/// correlated reply. The runtime can execute it asynchronously.
#[derive(Debug)]
#[must_use]
pub struct Invocation {
    id: u32,
    target: String,
    operation: Operation,
}

impl Invocation {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn operation(&self) -> &Operation {
        &self.operation
    }

    pub fn respond(self, result: Result<Reply, Fault>) -> Frame {
        match result.and_then(|reply| encode_reply(&self.operation, reply)) {
            Ok(payload) => response(Kind::Reply, self.id, payload),
            Err(fault) => fault_frame(self.id, fault),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Initial,
    Negotiated,
    Opened,
}

/// One server-side TNP/1 session. The driver validates framing before calling
/// `handle` and completes each response before handling the next frame.
#[derive(Debug)]
pub struct ServerSession {
    phase: Phase,
    welcome: Vec<u8>,
}

impl ServerSession {
    pub fn new(server: &str) -> Result<Self, Fault> {
        identity(server)?;
        let pid = std::process::id().to_string();
        let mut fields = SETTINGS.to_vec();
        fields.extend([
            ("server", server),
            ("max_frame", MAX_FRAME_TEXT),
            ("pid", &pid),
        ]);
        Ok(Self {
            phase: Phase::Initial,
            welcome: encode_record(&fields)?,
        })
    }

    /// Faults are correlated to the input frame and leave the phase unchanged.
    pub fn handle(
        &mut self,
        frame: &Frame<impl AsRef<[u8]>>,
        router: &(impl Router + ?Sized),
    ) -> ServerAction {
        match self.exchange(frame, router) {
            Ok(action) => action,
            Err(fault) => ServerAction::Respond(fault_frame(frame.id(), fault)),
        }
    }

    fn exchange(
        &mut self,
        frame: &Frame<impl AsRef<[u8]>>,
        router: &(impl Router + ?Sized),
    ) -> Result<ServerAction, Fault> {
        let id = frame.id();
        let payload = frame.payload();
        match (self.phase, frame.kind()) {
            (Phase::Initial, Kind::Hello) => {
                check_settings(&decode_record(payload)?)?;
                self.phase = Phase::Negotiated;
                Ok(ServerAction::Respond(response(
                    Kind::Welcome,
                    id,
                    self.welcome.clone(),
                )))
            }
            (Phase::Negotiated | Phase::Opened, Kind::Open) => {
                let fields = decode_record(payload)?;
                let device = field(&fields, "device")?;
                identity(device)?;
                if !router.hosts(device) {
                    return Err(Fault::DeviceNotHosted);
                }
                let opened = encode_record(&[("device", device)])?;
                self.phase = Phase::Opened;
                Ok(ServerAction::Respond(response(Kind::Opened, id, opened)))
            }
            (Phase::Opened, Kind::Request) => {
                let (target, operation) = decode_request(payload)?;
                if !router.hosts(target) {
                    return Err(Fault::DeviceNotHosted);
                }
                let operation = operation.ok_or(Fault::UnknownOperation)?;
                if let Operation::Command(command) = &operation {
                    // These intercepts belong to the legacy kernel, not to the
                    // pilot. In particular Init may reset the device.
                    if ["Init", "State", "Status"]
                        .iter()
                        .any(|built_in| command.eq_ignore_ascii_case(built_in))
                    {
                        return Err(Fault::UnknownOperation);
                    }
                    match router.command_support(target, command) {
                        CommandSupport::Unknown => return Err(Fault::UnknownOperation),
                        CommandSupport::Unsupported => return Err(Fault::Unsupported),
                        CommandSupport::VoidToLongArray => {}
                    }
                }
                Ok(ServerAction::Invoke(Invocation {
                    id,
                    target: target.to_owned(),
                    operation,
                }))
            }
            _ => Err(Fault::Malformed),
        }
    }
}

fn fault_frame(id: u32, fault: Fault) -> Frame {
    response(Kind::Fault, id, fault.encode())
}

fn response(kind: Kind, id: u32, payload: Vec<u8>) -> Frame {
    Frame::new(kind, id, payload).expect("validated server frame")
}
