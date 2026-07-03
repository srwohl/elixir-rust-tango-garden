//! docs/16 §A "AdminDevice" — the per-server admin device
//! (`dserver/<exec>/<inst>`), mirroring `Tango.AdminDevice`. Every server
//! process exports exactly one, reached by asking the target device for its
//! own `adm_name` (`Device::adm_name`, a CORBA readonly attribute) and then
//! resolving that name through the Database exactly like any other device —
//! there is nothing special about an admin device's *connection*, only about
//! which commands it answers (`AddObjPolling`, `LockDevice`,
//! `AddLoggingTarget`, ... — docs/16 §B). `ops/polling.rs`, `ops/locking.rs`,
//! and `ops/logging.rs` are all thin `command_inout` calls through here.

use tango_types::generated::TangoAny;

use crate::device_proxy::{DeviceProxy, InvokeError, NewError};

/// A client handle to a Tango admin device. A newtype, not a distinct
/// connection or protocol: `AdminDevice(DeviceProxy)` because admin devices
/// are ordinary devices that happen to answer a fixed vocabulary of
/// lifecycle/polling/locking/logging commands (docs/18 axis 2).
pub struct AdminDevice(pub(crate) DeviceProxy);

/// A failure resolving or reaching a device's admin device.
#[derive(Debug, Clone)]
pub enum AdminError {
    /// `adm_name` itself failed (transport, version, or `DevFailed`).
    AdmName(InvokeError),
    /// The admin device name `adm_name` returned did not resolve to a live
    /// proxy (Database lookup, IOR parse, ...).
    Connect(NewError),
}

impl AdminDevice {
    /// `command_inout` on the admin device — the one op every
    /// polling/locking/logging wrapper needs; no admin-specific plumbing
    /// beyond routing to this device instead of the target one.
    pub async fn command_inout(
        &self,
        command: &str,
        argin: tango_types::generated::TangoAny,
    ) -> Result<tango_types::generated::TangoAny, InvokeError> {
        self.0.command_inout(command, argin).await
    }

    /// The `{host, port}` this admin device connects to — the same endpoint
    /// as its target device whenever they're served by the same process
    /// (the common case), which is what lets `ops/polling.rs`/`locking.rs`/
    /// `logging.rs` share one physical connection with the target device's
    /// own calls (docs/18b).
    pub fn endpoint(&self) -> (&str, u16) {
        self.0.endpoint()
    }
}

impl DeviceProxy {
    /// This device's admin device, resolved through the same Database
    /// discovery every named `DeviceProxy` uses (`TANGO_HOST`). Two calls for
    /// two different target devices served by the same process each resolve
    /// and connect independently — no admin-device cache here (docs/18's
    /// registry already shares the underlying *connection* per endpoint, so
    /// two admin devices on the same server share a connection actor even
    /// though this method builds a fresh `DeviceProxy` each time).
    pub async fn admin(&self) -> Result<AdminDevice, AdminError> {
        let name = self.adm_name().await.map_err(AdminError::AdmName)?;
        let dev = DeviceProxy::new(&name).await.map_err(AdminError::Connect)?;
        Ok(AdminDevice(dev))
    }
}

/// The combined failure mode for an admin-forwarded op (`ops/polling.rs`,
/// `ops/locking.rs`, `ops/logging.rs`): reaching this device's own name or
/// its admin device can fail, and so can the forwarded `command_inout`
/// itself, or that command's reply can be a shape the wrapper does not
/// recognize (a protocol violation, not something to index into and panic
/// on — the same discipline `InvokeError::EmptyReply` already applies at the
/// `DeviceProxy::invoke` choke point).
#[derive(Debug, Clone)]
pub enum AdminOpError {
    Admin(AdminError),
    Invoke(InvokeError),
    UnexpectedReply(TangoAny),
}

impl From<AdminError> for AdminOpError {
    fn from(e: AdminError) -> Self {
        AdminOpError::Admin(e)
    }
}

impl From<InvokeError> for AdminOpError {
    fn from(e: InvokeError) -> Self {
        AdminOpError::Invoke(e)
    }
}
