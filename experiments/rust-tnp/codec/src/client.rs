use thiserror::Error;

use crate::payload::{
    check_settings, decode_record, decode_reply, encode_record, encode_request, field, identity,
    MAX_FRAME_TEXT, SETTINGS,
};
use crate::{Fault, Frame, Kind, Operation, Reply};

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ClientError {
    #[error("a TNP exchange is already pending")]
    Busy,
    #[error("this operation is not allowed in the current TNP phase")]
    WrongPhase,
    #[error("the TNP session is no longer usable")]
    Closed,
    #[error("cannot encode TNP request: {0}")]
    InvalidLocal(Fault),
    #[error("unexpected TNP response kind or request ID")]
    UnexpectedResponse,
    #[error("invalid TNP peer payload: {0}")]
    InvalidPeer(Fault),
    #[error("peer did not confirm the expected TNP {0} identity")]
    IdentityMismatch(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    Welcome,
    Opened,
    Reply(Reply),
    /// A valid correlated fault; the previously confirmed phase is unchanged.
    Fault(Fault),
}

#[derive(Debug)]
enum Phase {
    Initial,
    Negotiated,
    Opened(String),
    Closed,
}

#[derive(Debug)]
enum Exchange {
    Hello,
    Open(String),
    Request(Operation),
}

impl Exchange {
    fn response_kind(&self) -> Kind {
        match self {
            Self::Hello => Kind::Welcome,
            Self::Open(_) => Kind::Opened,
            Self::Request(_) => Kind::Reply,
        }
    }
}

/// One sequential exchange at a time. Discard the session on a transport or
/// framing failure; this type never replays requests, including on a fault.
#[derive(Debug)]
pub struct ClientSession {
    expected_server: String,
    phase: Phase,
    next_id: u32,
    pending: Option<(u32, Exchange)>,
}

impl ClientSession {
    /// The expected server identity comes from discovery, not from the peer.
    pub fn new(expected_server: impl Into<String>) -> Result<Self, ClientError> {
        let expected_server = expected_server.into();
        identity(&expected_server).map_err(ClientError::InvalidLocal)?;
        Ok(Self {
            expected_server,
            phase: Phase::Initial,
            next_id: 1,
            pending: None,
        })
    }

    pub fn hello(&mut self) -> Result<Frame, ClientError> {
        self.check_idle()?;
        if !matches!(self.phase, Phase::Initial) {
            return Err(ClientError::WrongPhase);
        }
        let payload = encode_record(&SETTINGS).map_err(ClientError::InvalidLocal)?;
        Ok(self.start(Kind::Hello, payload, Exchange::Hello))
    }

    /// Confirm a canonical device name; a successful reopen replaces the
    /// default target for subsequent requests.
    pub fn open(&mut self, device: impl Into<String>) -> Result<Frame, ClientError> {
        self.check_idle()?;
        if !matches!(self.phase, Phase::Negotiated | Phase::Opened(_)) {
            return Err(ClientError::WrongPhase);
        }
        let device = device.into();
        identity(&device).map_err(ClientError::InvalidLocal)?;
        let payload = encode_record(&[("device", &device)]).map_err(ClientError::InvalidLocal)?;
        Ok(self.start(Kind::Open, payload, Exchange::Open(device)))
    }

    /// Build a request with the confirmed device as its explicit target.
    pub fn request(&mut self, operation: Operation) -> Result<Frame, ClientError> {
        self.check_idle()?;
        let Phase::Opened(target) = &self.phase else {
            return Err(ClientError::WrongPhase);
        };
        let payload = encode_request(target, &operation).map_err(ClientError::InvalidLocal)?;
        Ok(self.start(Kind::Request, payload, Exchange::Request(operation)))
    }

    /// Consume the one pending response. A malformed, miscorrelated or
    /// misidentified response makes the session unusable.
    pub fn receive(&mut self, frame: &Frame<impl AsRef<[u8]>>) -> Result<ClientEvent, ClientError> {
        if matches!(self.phase, Phase::Closed) {
            return Err(ClientError::Closed);
        }
        let response = self.accept_response(frame);
        if response.is_err() {
            self.phase = Phase::Closed;
        }
        response
    }

    fn check_idle(&self) -> Result<(), ClientError> {
        if matches!(self.phase, Phase::Closed) {
            return Err(ClientError::Closed);
        }
        if self.pending.is_some() {
            return Err(ClientError::Busy);
        }
        Ok(())
    }

    fn start(&mut self, kind: Kind, payload: Vec<u8>, exchange: Exchange) -> Frame {
        let id = if kind == Kind::Hello {
            0
        } else {
            let id = self.next_id;
            self.next_id = id.checked_add(1).unwrap_or(1);
            id
        };
        self.pending = Some((id, exchange));
        Frame::new(kind, id, payload).expect("validated client frame")
    }

    fn accept_response(
        &mut self,
        frame: &Frame<impl AsRef<[u8]>>,
    ) -> Result<ClientEvent, ClientError> {
        let (id, exchange) = self.pending.take().ok_or(ClientError::UnexpectedResponse)?;
        let kind = frame.kind();
        if frame.id() != id || (kind != Kind::Fault && kind != exchange.response_kind()) {
            return Err(ClientError::UnexpectedResponse);
        }
        let payload = frame.payload();
        if kind == Kind::Fault {
            return Fault::decode(payload)
                .map(ClientEvent::Fault)
                .map_err(ClientError::InvalidPeer);
        }
        match exchange {
            Exchange::Hello => {
                let fields = decode_record(payload).map_err(ClientError::InvalidPeer)?;
                check_settings(&fields).map_err(ClientError::InvalidPeer)?;
                if field(&fields, "max_frame").map_err(ClientError::InvalidPeer)? != MAX_FRAME_TEXT
                {
                    return Err(ClientError::InvalidPeer(Fault::Unsupported));
                }
                let server = field(&fields, "server").map_err(ClientError::InvalidPeer)?;
                identity(server).map_err(ClientError::InvalidPeer)?;
                if !server.eq_ignore_ascii_case(&self.expected_server)
                    && server.to_lowercase() != self.expected_server.to_lowercase()
                {
                    return Err(ClientError::IdentityMismatch("server"));
                }
                self.phase = Phase::Negotiated;
                Ok(ClientEvent::Welcome)
            }
            Exchange::Open(device) => {
                let fields = decode_record(payload).map_err(ClientError::InvalidPeer)?;
                let opened = field(&fields, "device").map_err(ClientError::InvalidPeer)?;
                identity(opened).map_err(ClientError::InvalidPeer)?;
                if opened != device {
                    return Err(ClientError::IdentityMismatch("device"));
                }
                self.phase = Phase::Opened(device);
                Ok(ClientEvent::Opened)
            }
            Exchange::Request(operation) => {
                let reply = decode_reply(&operation, payload).map_err(ClientError::InvalidPeer)?;
                if let (Operation::GetName, Reply::Text(actual), Phase::Opened(target)) =
                    (operation, &reply, &self.phase)
                {
                    if actual != target {
                        return Err(ClientError::IdentityMismatch("device"));
                    }
                }
                Ok(ClientEvent::Reply(reply))
            }
        }
    }
}
