//! The neutral "framed reply outcome" at the transport/servant boundary.
//!
//! Not IR-derived — a fixed prelude type shared by the generated server
//! contract (`tango-server-api`) and the GIOP framing that carries it
//! (`giop::frame_dispatch`).

use tango_cdr::DecodeError;

/// Outcome of a dispatch:
///   * `Reply` — an encoded reply body;
///   * `Fault` — an encoded `DevFailed` body: the operation raised a Tango
///     user exception (the reply-status framing is the transport's job, as it
///     is for `Reply`);
///   * `Malformed` — the request arguments failed to decode (hostile / short
///     body), surfaced as a typed error rather than a panic;
///   * `UnknownOp` — no such operation on this interface or its parents;
///   * `UnsupportedCodec` — an operation on the `Opaque` (`any`/pipe) seam.
#[derive(Debug, Clone, PartialEq)]
pub enum Dispatch {
    Reply(Vec<u8>),
    Fault(Vec<u8>),
    Malformed(DecodeError),
    UnknownOp,
    UnsupportedCodec,
}
