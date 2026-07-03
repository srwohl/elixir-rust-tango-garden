//! The server skeleton is runtime-agnostic, so it is proven structurally: a
//! tiny hand-written device implements a few trait methods, and `dispatch_*`
//! must decode the request args, call the right method, and encode the reply.
//!
//! Expected bytes are built with the *same* `Cdr` codec the differential test
//! already pinned to the omniORB oracle — so this asserts the generated dispatch
//! wiring (arg decode + method selection + reply encode + inherits delegation)
//! is correct, without re-proving the codec.

use tango_cdr::{Cdr, CdrWriter};
use tango_server_api::server::{
    dispatch_Device, dispatch_Device_5, Device, Device_2, Device_3, Device_4, Device_5, Dispatch,
};
use tango_types::generated::{DevFailed, DevState, TangoAny};

fn encoded<T: Cdr>(v: &T) -> Vec<u8> {
    let mut w = CdrWriter::new();
    v.cdr_encode(&mut w);
    w.into_bytes()
}

// ---- a minimal base-Device server; defaults cover the ops we don't serve ----
struct TestDev;

impl Device for TestDev {
    fn _get_name(&mut self) -> Result<String, DevFailed> {
        Ok("tango/test/1".to_string())
    }
    fn _get_state(&mut self) -> Result<DevState, DevFailed> {
        Ok(DevState::RUNNING)
    }
    // proves the 1-arg path: the decoded `long` reaches the method.
    fn black_box(&mut self, a0: i32) -> Result<Vec<String>, DevFailed> {
        Ok(vec![format!("n={a0}")])
    }
    fn ping(&mut self) -> Result<(), DevFailed> {
        // void op — no return body
        Ok(())
    }
    // proves the CORBA `any` path: the arg is decoded to a typed `TangoAny`
    // carrier and the typed reply is encoded back to a wire `Any`.
    fn command_inout(&mut self, a0: String, a1: TangoAny) -> Result<TangoAny, DevFailed> {
        Ok(match (a0.as_str(), a1) {
            ("double_it", TangoAny::DevLong(n)) => TangoAny::DevLong(n * 2),
            _ => TangoAny::DevVoid,
        })
    }
}

#[test]
fn dispatch_zero_arg_reply() {
    let mut d = TestDev;
    assert_eq!(
        dispatch_Device(&mut d, "_get_name", &[]),
        Dispatch::Reply(encoded(&"tango/test/1".to_string()))
    );
    assert_eq!(
        dispatch_Device(&mut d, "_get_state", &[]),
        Dispatch::Reply(encoded(&DevState::RUNNING))
    );
}

#[test]
fn dispatch_decodes_one_arg() {
    let mut d = TestDev;
    let body = encoded(&42i32);
    assert_eq!(
        dispatch_Device(&mut d, "black_box", &body),
        Dispatch::Reply(encoded(&vec!["n=42".to_string()]))
    );
}

#[test]
fn dispatch_void_reply_is_empty() {
    let mut d = TestDev;
    assert_eq!(
        dispatch_Device(&mut d, "ping", &[]),
        Dispatch::Reply(Vec::new())
    );
}

#[test]
fn dispatch_decodes_and_encodes_corba_any() {
    let mut d = TestDev;
    // command_inout(cmd: string, argin: any) -> any. Build the request body with
    // the same codec, dispatch, and assert the typed reply re-encodes correctly.
    let mut body = encoded(&"double_it".to_string());
    {
        let mut w = CdrWriter::new();
        w.buf = body; // continue the same stream so Any alignment matches the wire
        TangoAny::DevLong(21).cdr_encode(&mut w);
        body = w.into_bytes();
    }
    assert_eq!(
        dispatch_Device(&mut d, "command_inout", &body),
        Dispatch::Reply(encoded(&TangoAny::DevLong(42)))
    );
}

#[test]
fn unknown_op_is_reported() {
    let mut d = TestDev;
    assert_eq!(
        dispatch_Device(&mut d, "no_such_op", &[]),
        Dispatch::UnknownOp
    );
}

// ---- inherits delegation: a Device_5 server answering an inherited base op ----
struct Dev5;
impl Device for Dev5 {
    fn _get_name(&mut self) -> Result<String, DevFailed> {
        Ok("dev5".to_string())
    }
}
impl Device_2 for Dev5 {}
impl Device_3 for Dev5 {}
impl Device_4 for Dev5 {}
impl Device_5 for Dev5 {}

#[test]
fn dispatch_delegates_up_the_inherits_chain() {
    let mut d = Dev5;
    // `_get_name` is introduced on base Device; dispatch_Device_5 must walk the
    // chain down to it and reach the override.
    assert_eq!(
        dispatch_Device_5(&mut d, "_get_name", &[]),
        Dispatch::Reply(encoded(&"dev5".to_string()))
    );
    // No current Tango op reaches the `Opaque`/`UnsupportedCodec` seam — it
    // exists only for a bare `objref` slot, which no IDL operation uses (see
    // `Tango.Codegen.RustServer`'s moduledoc). `read_pipe_5` used to be the
    // one example (`DevPipeDataElt`'s `recursive_ref` was unsupported); it is
    // now fully typed, proven live client-side in tango-client's pipe ops.
    assert_eq!(
        dispatch_Device_5(&mut d, "no_such_op", &[]),
        Dispatch::UnknownOp
    );
}
