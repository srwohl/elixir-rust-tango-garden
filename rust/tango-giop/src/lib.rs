//! GIOP message framing, fragmentation, and sans-I/O client state.

pub mod connection;
pub mod dispatch;
pub mod fragment;
pub mod giop;
pub mod quic;

pub use dispatch::Dispatch;

/// Binding-specific validation of an inbound header, before waiting for its body.
pub type HeaderPolicy<E> = fn(&giop::MessageHeader) -> Result<(), E>;
