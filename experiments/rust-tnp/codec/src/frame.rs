use thiserror::Error;

const PREFIX_LEN: usize = 4;
const ENVELOPE_LEN: usize = 8;
const HEADER_LEN: usize = PREFIX_LEN + ENVELOPE_LEN;
/// Maximum value of the length field; excludes the four-byte prefix.
pub const MAX_FRAME_LEN: usize = 65_536;
pub const MAX_PAYLOAD_LEN: usize = MAX_FRAME_LEN - ENVELOPE_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Hello = 1,
    Welcome = 2,
    Open = 3,
    Opened = 4,
    Request = 5,
    Reply = 6,
    Fault = 7,
}

impl Kind {
    fn decode(value: u8) -> Result<Self, FrameError> {
        Ok(match value {
            1 => Self::Hello,
            2 => Self::Welcome,
            3 => Self::Open,
            4 => Self::Opened,
            5 => Self::Request,
            6 => Self::Reply,
            7 => Self::Fault,
            _ => return Err(FrameError::InvalidHeader),
        })
    }

    fn valid_id(self, id: u32) -> bool {
        match self {
            Self::Hello | Self::Welcome => id == 0,
            Self::Fault => true,
            _ => id != 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("TNP length is outside 8..=65536")]
    InvalidLength,
    #[error("invalid TNP frame type, flags, reserved bits, or request ID")]
    InvalidHeader,
}

/// The validated TNP envelope. Incoming frames can borrow the receive buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<P = Vec<u8>> {
    kind: Kind,
    id: u32,
    payload: P,
}

impl<P: AsRef<[u8]>> Frame<P> {
    pub fn new(kind: Kind, id: u32, payload: P) -> Result<Self, FrameError> {
        if payload.as_ref().len() > MAX_PAYLOAD_LEN {
            return Err(FrameError::InvalidLength);
        }
        if !kind.valid_id(id) {
            return Err(FrameError::InvalidHeader);
        }
        Ok(Self { kind, id, payload })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn payload(&self) -> &[u8] {
        self.payload.as_ref()
    }

    pub fn encode(&self) -> Vec<u8> {
        let len = ENVELOPE_LEN + self.payload().len();
        let mut bytes = Vec::with_capacity(PREFIX_LEN + len);
        bytes.extend_from_slice(&(len as u32).to_be_bytes());
        bytes.extend_from_slice(&[self.kind as u8, 0, 0, 0]);
        bytes.extend_from_slice(&self.id.to_be_bytes());
        bytes.extend_from_slice(self.payload());
        bytes
    }
}

/// Check a prefix before allocating or waiting for the body. The returned size
/// includes the prefix itself.
pub fn frame_size(prefix: [u8; 4]) -> Result<usize, FrameError> {
    let len = u32::from_be_bytes(prefix) as usize;
    if !(ENVELOPE_LEN..=MAX_FRAME_LEN).contains(&len) {
        return Err(FrameError::InvalidLength);
    }
    Ok(PREFIX_LEN + len)
}

/// A validated frame and the unconsumed bytes, both borrowed from the input.
pub type DecodedFrame<'a> = (Frame<&'a [u8]>, &'a [u8]);

/// Decode one frame and return the unconsumed bytes. `None` means more bytes
/// are needed; a nonempty incomplete buffer at EOF is a truncated frame. On
/// `Err`, close the session without trying to scan for another frame.
pub fn decode_frame(bytes: &[u8]) -> Result<Option<DecodedFrame<'_>>, FrameError> {
    let Some(prefix) = bytes.get(..PREFIX_LEN) else {
        return Ok(None);
    };
    let size = frame_size(prefix.try_into().unwrap())?;
    if bytes.len() < HEADER_LEN {
        return Ok(None);
    }
    let kind = Kind::decode(bytes[4])?;
    let id = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    if bytes[5..8] != [0, 0, 0] || !kind.valid_id(id) {
        return Err(FrameError::InvalidHeader);
    }
    let Some(payload) = bytes.get(HEADER_LEN..size) else {
        return Ok(None);
    };
    Ok(Some((Frame { kind, id, payload }, &bytes[size..])))
}
