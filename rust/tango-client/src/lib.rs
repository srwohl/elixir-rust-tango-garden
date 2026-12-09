//! High-level, always-async `DeviceProxy` client.

mod admin;
mod connection;
mod db;
mod device_proxy;
mod events;
mod group;
#[cfg(feature = "giop-quic")]
mod negotiation;
mod ops;
mod registry;
mod tango_host;

pub use admin::{AdminDevice, AdminError, AdminOpError};
pub use db::{Database, DbDeviceEndpoints, DbDeviceInfo, DbError, DbProperties};
pub use device_proxy::{DeviceProxy, InvokeError, NewError, SelectedTransport, VersionError};
pub use events::{
    Drained, Event, EventError, EventRendezvous, EventSink, EventStream, EventType, EventValue,
    SinkHandle, SubscriptionId, HEARTBEAT_TIMEOUT_REASON,
};
pub use group::{Group, GroupError, GroupReply};
#[cfg(feature = "giop-quic")]
pub use negotiation::{FallbackPolicy, NegotiationError};
pub use ops::locking::LockerInfo;
pub use ops::properties::PropertyError;
