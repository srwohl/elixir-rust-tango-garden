//! Tango ZMQ event wire format. See [`wire`] for sans-IO decoding and the
//! alignment write-up (docs/18-client-runtime.md, C6).

pub mod wire;

#[cfg(feature = "tokio")]
pub mod consumer;
#[cfg(feature = "tokio")]
pub mod supplier;
