//! High-level, always-async `DeviceProxy` client.

mod connection;
mod db;
mod device_proxy;
mod ops;
mod registry;
mod tango_host;

pub use db::{Database, DbError};
pub use device_proxy::{DeviceProxy, InvokeError, NewError, VersionError};
