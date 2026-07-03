//! One file per docs/16 §A row, each `impl DeviceProxy` — the op-matrix
//! discipline (docs/18 decision 5). Every op here does exactly three things:
//! encode args, call [`crate::device_proxy::DeviceProxy::invoke`] (the one
//! choke point that version-gates and shares connections), decode the reply.
//! No op file touches a connection or the registry directly.

mod attribute;
mod command;
mod info;
pub(crate) mod locking;
mod logging;
mod pipe;
mod polling;
pub(crate) mod properties;

/// cppTango's `ClntIdent`: which client-library flavor is calling, sent on
/// every write-shaped op from `Device_4` onward (attribute writes, pipe
/// writes, config writes). This client always identifies as `CPP` carrying
/// the OS process id — the same identity cppTango's own C++ client sends,
/// and the one every server-side `ClntIdent` decode already expects.
pub(super) fn clnt_ident() -> tango_types::generated::ClntIdent {
    tango_types::generated::ClntIdent::CPP(std::process::id())
}
