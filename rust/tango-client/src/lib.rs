//! High-level, always-async `DeviceProxy` client.

mod device_proxy;
mod tango_host;

pub use device_proxy::{DeviceProxy, NewError, VersionError};
