//! Tango ZMQ event wire format — sans-io. See [`wire`] for the frame/body
//! decode and the alignment write-up (docs/18-client-runtime.md, C6).

pub mod wire;

#[cfg(feature = "tokio")]
pub mod consumer;
