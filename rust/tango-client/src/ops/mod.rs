//! One file per docs/16 §A row, each `impl DeviceProxy` — the op-matrix
//! discipline (docs/18 decision 5). Every op here does exactly three things:
//! encode args, call [`crate::device_proxy::DeviceProxy::invoke`] (the one
//! choke point that version-gates and shares connections), decode the reply.
//! No op file touches a connection or the registry directly.

mod attribute;
mod command;
mod info;

pub use attribute::ALL_ATTRIBUTES;
