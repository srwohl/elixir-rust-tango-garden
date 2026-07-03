//! docs/16 §A "Command" — `command_inout`, the one op through which nearly
//! all Tango device-specific behavior is invoked: `command_inout(name, any)
//! -> any`, the same wire shape proven server-side in
//! `tango-server-api/tests/server_dispatch.rs`
//! (`dispatch_decodes_and_encodes_corba_any`).

use tango_cdr::{Cdr, CdrWriter};
use tango_types::generated::TangoAny;

use crate::device_proxy::{decode_reply, DeviceProxy, InvokeError};

impl DeviceProxy {
    /// `Device::command_inout(command, argin) -> argout`. `argin` is a
    /// closed-set Tango carrier ([`TangoAny::DevVoid`] for no input);
    /// encoding continues the same CDR stream (command name, then the `Any`)
    /// so alignment matches the wire exactly as the server-side dispatch
    /// test expects.
    pub async fn command_inout(
        &self,
        command: &str,
        argin: TangoAny,
    ) -> Result<TangoAny, InvokeError> {
        let mut w = CdrWriter::new();
        command.to_string().cdr_encode(&mut w);
        argin.cdr_encode(&mut w);
        let body = w.into_bytes();

        let reply = self.invoke(1, "command_inout", &body).await?;
        decode_reply(&reply)
    }
}
