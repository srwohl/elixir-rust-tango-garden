//! GIOP message framing and fragmentation.

pub mod dispatch;
pub mod fragment;
pub mod giop;

pub use dispatch::Dispatch;
