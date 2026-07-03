//! High-level, always-async `DeviceProxy` client.

mod connection;
mod device_proxy;
mod ops;
mod registry;
mod tango_host;

pub use device_proxy::{DeviceProxy, InvokeError, NewError, VersionError};
pub use ops::ALL_ATTRIBUTES;
