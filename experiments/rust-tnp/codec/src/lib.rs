//! Sans-I/O implementation of the TNP/1 loopback pilot and its counter profile.
//! A driver reads/writes frames over its chosen transport. Neither this crate
//! nor a device handler owns sockets, TLS credentials, or Database discovery.

mod client;
mod frame;
mod payload;
mod server;

pub use client::{ClientError, ClientEvent, ClientSession};
pub use frame::{
    decode_frame, frame_size, DecodedFrame, Frame, FrameError, Kind, MAX_FRAME_LEN, MAX_PAYLOAD_LEN,
};
pub use payload::{Fault, Operation, Reply};
pub use server::{CommandSupport, Invocation, Router, ServerAction, ServerSession};

pub const ALPN: &[u8] = b"tnp/1";
