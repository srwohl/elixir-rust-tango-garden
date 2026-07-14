//! Device-server runtime: the process that owns listening sockets, device
//! instances, class-level command/attribute/pipe registration, polling,
//! event publication, locking, and the admin device. See docs/20 in the
//! parent repo for the design this crate builds toward.
pub mod acceptor;
pub mod blocking;
pub mod device_class;
pub mod device;
pub mod dispatch;