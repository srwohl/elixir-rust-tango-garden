//! High-level, always-async `DeviceProxy` client.

mod admin;
mod connection;
mod db;
mod device_proxy;
mod events;
mod ops;
mod registry;
mod tango_host;

pub use admin::{AdminDevice, AdminError, AdminOpError};
pub use db::{Database, DbError};
pub use device_proxy::{DeviceProxy, InvokeError, NewError, VersionError};
pub use events::{
    Drained, Event, EventError, EventSink, EventStream, EventType, EventValue, SubscriptionId,
};
pub use ops::locking::LockerInfo;
pub use ops::properties::PropertyError;
