//! docs/16 §A "Connect / info" — the base `Device` ops every Tango device
//! answers regardless of IDL version: `ping`, `state`, `status`, `info`.
//! None take arguments, so there is nothing to encode; each just invokes and
//! decodes.

use tango_types::generated::{DevInfo, DevState};

use crate::device_proxy::{decode_reply, DeviceProxy, InvokeError};

impl DeviceProxy {
    /// `Device::ping` — round-trips with an empty reply; `Ok(())` means the
    /// device answered.
    pub async fn ping(&self) -> Result<(), InvokeError> {
        self.invoke(1, "ping", &[]).await?;
        Ok(())
    }

    /// `Device::_get_state` (the `state` pseudo-attribute's getter on the
    /// wire).
    pub async fn state(&self) -> Result<DevState, InvokeError> {
        let reply = self.invoke(1, "_get_state", &[]).await?;
        decode_reply(&reply)
    }

    /// `Device::_get_status`.
    pub async fn status(&self) -> Result<String, InvokeError> {
        let reply = self.invoke(1, "_get_status", &[]).await?;
        decode_reply(&reply)
    }

    /// `Device::info`.
    pub async fn info(&self) -> Result<DevInfo, InvokeError> {
        let reply = self.invoke(1, "info", &[]).await?;
        decode_reply(&reply)
    }
}
