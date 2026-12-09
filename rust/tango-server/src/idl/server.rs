// Generated server traits and dispatch from the Tango IDL.
#![allow(
    non_camel_case_types,
    non_snake_case,
    dead_code,
    unused_imports,
    unused_variables,
    unused_mut
)]

use tango_cdr::{Cdr, CdrReader, CdrWriter, DecodeError};
pub use tango_giop::Dispatch;
use tango_types::generated::*;

/// Raw CDR bytes for a slot whose typed codec is not yet generated (a bare
/// CORBA `objref`). The enrichment seam: a later profile replaces this
/// with a typed value.
#[derive(Debug, Clone, PartialEq)]
pub struct Opaque(pub Vec<u8>);

/// Encode any `Cdr` value (a reply or a `DevFailed` fault body) to bytes.
fn encode_reply<T: Cdr>(v: &T) -> Vec<u8> {
    let mut w = CdrWriter::new();
    v.cdr_encode(&mut w);
    w.into_bytes()
}

pub trait Device {
    /// IDL `Device::_get_adm_name`
    fn _get_adm_name(&mut self) -> Result<String, DevFailed> {
        unimplemented!("Device::_get_adm_name not implemented")
    }

    /// IDL `Device::_get_description`
    fn _get_description(&mut self) -> Result<String, DevFailed> {
        unimplemented!("Device::_get_description not implemented")
    }

    /// IDL `Device::_get_name`
    fn _get_name(&mut self) -> Result<String, DevFailed> {
        unimplemented!("Device::_get_name not implemented")
    }

    /// IDL `Device::_get_state`
    fn _get_state(&mut self) -> Result<DevState, DevFailed> {
        unimplemented!("Device::_get_state not implemented")
    }

    /// IDL `Device::_get_status`
    fn _get_status(&mut self) -> Result<String, DevFailed> {
        unimplemented!("Device::_get_status not implemented")
    }

    /// IDL `Device::black_box`
    fn black_box(&mut self, a0: i32) -> Result<Vec<String>, DevFailed> {
        unimplemented!("Device::black_box not implemented")
    }

    /// IDL `Device::command_inout`
    fn command_inout(&mut self, a0: String, a1: TangoAny) -> Result<TangoAny, DevFailed> {
        unimplemented!("Device::command_inout not implemented")
    }

    /// IDL `Device::command_list_query`
    fn command_list_query(&mut self) -> Result<Vec<DevCmdInfo>, DevFailed> {
        unimplemented!("Device::command_list_query not implemented")
    }

    /// IDL `Device::command_query`
    fn command_query(&mut self, a0: String) -> Result<DevCmdInfo, DevFailed> {
        unimplemented!("Device::command_query not implemented")
    }

    /// IDL `Device::get_attribute_config`
    fn get_attribute_config(&mut self, a0: Vec<String>) -> Result<Vec<AttributeConfig>, DevFailed> {
        unimplemented!("Device::get_attribute_config not implemented")
    }

    /// IDL `Device::info`
    fn info(&mut self) -> Result<DevInfo, DevFailed> {
        unimplemented!("Device::info not implemented")
    }

    /// IDL `Device::ping`
    fn ping(&mut self) -> Result<(), DevFailed> {
        unimplemented!("Device::ping not implemented")
    }

    /// IDL `Device::read_attributes`
    fn read_attributes(&mut self, a0: Vec<String>) -> Result<Vec<AttributeValue>, DevFailed> {
        unimplemented!("Device::read_attributes not implemented")
    }

    /// IDL `Device::set_attribute_config`
    fn set_attribute_config(&mut self, a0: Vec<AttributeConfig>) -> Result<(), DevFailed> {
        unimplemented!("Device::set_attribute_config not implemented")
    }

    /// IDL `Device::write_attributes`
    fn write_attributes(&mut self, a0: Vec<AttributeValue>) -> Result<(), DevFailed> {
        unimplemented!("Device::write_attributes not implemented")
    }
}

/// Decode args, call the matching `Device` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device<D: Device>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "_get_adm_name" => {
            let mut r = CdrReader::new(body);
            match dev._get_adm_name() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "_get_description" => {
            let mut r = CdrReader::new(body);
            match dev._get_description() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "_get_name" => {
            let mut r = CdrReader::new(body);
            match dev._get_name() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "_get_state" => {
            let mut r = CdrReader::new(body);
            match dev._get_state() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "_get_status" => {
            let mut r = CdrReader::new(body);
            match dev._get_status() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "black_box" => {
            let mut r = CdrReader::new(body);
            let a0 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.black_box(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_inout" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <TangoAny as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_inout(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_list_query" => {
            let mut r = CdrReader::new(body);
            match dev.command_list_query() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_query" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_query(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "get_attribute_config" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.get_attribute_config(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "info" => {
            let mut r = CdrReader::new(body);
            match dev.info() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "ping" => {
            let mut r = CdrReader::new(body);
            match dev.ping() {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attributes" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attributes(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "set_attribute_config" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeConfig> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.set_attribute_config(a0) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_attributes" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeValue> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_attributes(a0) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        _ => Dispatch::UnknownOp,
    }
}

pub trait Device_2: Device {
    /// IDL `Device_2::command_inout_2`
    fn command_inout_2(
        &mut self,
        a0: String,
        a1: TangoAny,
        a2: DevSource,
    ) -> Result<TangoAny, DevFailed> {
        unimplemented!("Device_2::command_inout_2 not implemented")
    }

    /// IDL `Device_2::command_inout_history_2`
    fn command_inout_history_2(
        &mut self,
        a0: String,
        a1: i32,
    ) -> Result<Vec<DevCmdHistory>, DevFailed> {
        unimplemented!("Device_2::command_inout_history_2 not implemented")
    }

    /// IDL `Device_2::command_list_query_2`
    fn command_list_query_2(&mut self) -> Result<Vec<DevCmdInfo_2>, DevFailed> {
        unimplemented!("Device_2::command_list_query_2 not implemented")
    }

    /// IDL `Device_2::command_query_2`
    fn command_query_2(&mut self, a0: String) -> Result<DevCmdInfo_2, DevFailed> {
        unimplemented!("Device_2::command_query_2 not implemented")
    }

    /// IDL `Device_2::get_attribute_config_2`
    fn get_attribute_config_2(
        &mut self,
        a0: Vec<String>,
    ) -> Result<Vec<AttributeConfig_2>, DevFailed> {
        unimplemented!("Device_2::get_attribute_config_2 not implemented")
    }

    /// IDL `Device_2::read_attribute_history_2`
    fn read_attribute_history_2(
        &mut self,
        a0: String,
        a1: i32,
    ) -> Result<Vec<DevAttrHistory>, DevFailed> {
        unimplemented!("Device_2::read_attribute_history_2 not implemented")
    }

    /// IDL `Device_2::read_attributes_2`
    fn read_attributes_2(
        &mut self,
        a0: Vec<String>,
        a1: DevSource,
    ) -> Result<Vec<AttributeValue>, DevFailed> {
        unimplemented!("Device_2::read_attributes_2 not implemented")
    }
}

/// Decode args, call the matching `Device_2` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device_2<D: Device_2>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "command_inout_2" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <TangoAny as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a2 = match <DevSource as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_inout_2(a0, a1, a2) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_inout_history_2" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_inout_history_2(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_list_query_2" => {
            let mut r = CdrReader::new(body);
            match dev.command_list_query_2() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_query_2" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_query_2(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "get_attribute_config_2" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.get_attribute_config_2(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attribute_history_2" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attribute_history_2(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attributes_2" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <DevSource as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attributes_2(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        other => dispatch_Device(dev, other, body),
    }
}

pub trait Device_3: Device_2 {
    /// IDL `Device_3::get_attribute_config_3`
    fn get_attribute_config_3(
        &mut self,
        a0: Vec<String>,
    ) -> Result<Vec<AttributeConfig_3>, DevFailed> {
        unimplemented!("Device_3::get_attribute_config_3 not implemented")
    }

    /// IDL `Device_3::info_3`
    fn info_3(&mut self) -> Result<DevInfo_3, DevFailed> {
        unimplemented!("Device_3::info_3 not implemented")
    }

    /// IDL `Device_3::read_attribute_history_3`
    fn read_attribute_history_3(
        &mut self,
        a0: String,
        a1: i32,
    ) -> Result<Vec<DevAttrHistory_3>, DevFailed> {
        unimplemented!("Device_3::read_attribute_history_3 not implemented")
    }

    /// IDL `Device_3::read_attributes_3`
    fn read_attributes_3(
        &mut self,
        a0: Vec<String>,
        a1: DevSource,
    ) -> Result<Vec<AttributeValue_3>, DevFailed> {
        unimplemented!("Device_3::read_attributes_3 not implemented")
    }

    /// IDL `Device_3::set_attribute_config_3`
    fn set_attribute_config_3(&mut self, a0: Vec<AttributeConfig_3>) -> Result<(), DevFailed> {
        unimplemented!("Device_3::set_attribute_config_3 not implemented")
    }

    /// IDL `Device_3::write_attributes_3`
    fn write_attributes_3(&mut self, a0: Vec<AttributeValue>) -> Result<(), DevFailed> {
        unimplemented!("Device_3::write_attributes_3 not implemented")
    }
}

/// Decode args, call the matching `Device_3` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device_3<D: Device_3>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "get_attribute_config_3" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.get_attribute_config_3(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "info_3" => {
            let mut r = CdrReader::new(body);
            match dev.info_3() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attribute_history_3" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attribute_history_3(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attributes_3" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <DevSource as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attributes_3(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "set_attribute_config_3" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeConfig_3> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.set_attribute_config_3(a0) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_attributes_3" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeValue> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_attributes_3(a0) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        other => dispatch_Device_2(dev, other, body),
    }
}

pub trait Device_4: Device_3 {
    /// IDL `Device_4::command_inout_4`
    fn command_inout_4(
        &mut self,
        a0: String,
        a1: TangoAny,
        a2: DevSource,
        a3: ClntIdent,
    ) -> Result<TangoAny, DevFailed> {
        unimplemented!("Device_4::command_inout_4 not implemented")
    }

    /// IDL `Device_4::command_inout_history_4`
    fn command_inout_history_4(
        &mut self,
        a0: String,
        a1: i32,
    ) -> Result<DevCmdHistory_4, DevFailed> {
        unimplemented!("Device_4::command_inout_history_4 not implemented")
    }

    /// IDL `Device_4::read_attribute_history_4`
    fn read_attribute_history_4(
        &mut self,
        a0: String,
        a1: i32,
    ) -> Result<DevAttrHistory_4, DevFailed> {
        unimplemented!("Device_4::read_attribute_history_4 not implemented")
    }

    /// IDL `Device_4::read_attributes_4`
    fn read_attributes_4(
        &mut self,
        a0: Vec<String>,
        a1: DevSource,
        a2: ClntIdent,
    ) -> Result<Vec<AttributeValue_4>, DevFailed> {
        unimplemented!("Device_4::read_attributes_4 not implemented")
    }

    /// IDL `Device_4::set_attribute_config_4`
    fn set_attribute_config_4(
        &mut self,
        a0: Vec<AttributeConfig_3>,
        a1: ClntIdent,
    ) -> Result<(), DevFailed> {
        unimplemented!("Device_4::set_attribute_config_4 not implemented")
    }

    /// IDL `Device_4::write_attributes_4`
    fn write_attributes_4(
        &mut self,
        a0: Vec<AttributeValue_4>,
        a1: ClntIdent,
    ) -> Result<(), DevFailed> {
        unimplemented!("Device_4::write_attributes_4 not implemented")
    }

    /// IDL `Device_4::write_read_attributes_4`
    fn write_read_attributes_4(
        &mut self,
        a0: Vec<AttributeValue_4>,
        a1: ClntIdent,
    ) -> Result<Vec<AttributeValue_4>, DevFailed> {
        unimplemented!("Device_4::write_read_attributes_4 not implemented")
    }
}

/// Decode args, call the matching `Device_4` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device_4<D: Device_4>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "command_inout_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <TangoAny as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a2 = match <DevSource as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a3 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_inout_4(a0, a1, a2, a3) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_inout_history_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_inout_history_4(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attribute_history_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attribute_history_4(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attributes_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <DevSource as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a2 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attributes_4(a0, a1, a2) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "set_attribute_config_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeConfig_3> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.set_attribute_config_4(a0, a1) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_attributes_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeValue_4> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_attributes_4(a0, a1) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_read_attributes_4" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeValue_4> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_read_attributes_4(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        other => dispatch_Device_3(dev, other, body),
    }
}

pub trait Device_5: Device_4 {
    /// IDL `Device_5::get_attribute_config_5`
    fn get_attribute_config_5(
        &mut self,
        a0: Vec<String>,
    ) -> Result<Vec<AttributeConfig_5>, DevFailed> {
        unimplemented!("Device_5::get_attribute_config_5 not implemented")
    }

    /// IDL `Device_5::get_pipe_config_5`
    fn get_pipe_config_5(&mut self, a0: Vec<String>) -> Result<Vec<PipeConfig>, DevFailed> {
        unimplemented!("Device_5::get_pipe_config_5 not implemented")
    }

    /// IDL `Device_5::read_attribute_history_5`
    fn read_attribute_history_5(
        &mut self,
        a0: String,
        a1: i32,
    ) -> Result<DevAttrHistory_5, DevFailed> {
        unimplemented!("Device_5::read_attribute_history_5 not implemented")
    }

    /// IDL `Device_5::read_attributes_5`
    fn read_attributes_5(
        &mut self,
        a0: Vec<String>,
        a1: DevSource,
        a2: ClntIdent,
    ) -> Result<Vec<AttributeValue_5>, DevFailed> {
        unimplemented!("Device_5::read_attributes_5 not implemented")
    }

    /// IDL `Device_5::read_pipe_5`
    fn read_pipe_5(&mut self, a0: String, a1: ClntIdent) -> Result<DevPipeData, DevFailed> {
        unimplemented!("Device_5::read_pipe_5 not implemented")
    }

    /// IDL `Device_5::set_attribute_config_5`
    fn set_attribute_config_5(
        &mut self,
        a0: Vec<AttributeConfig_5>,
        a1: ClntIdent,
    ) -> Result<(), DevFailed> {
        unimplemented!("Device_5::set_attribute_config_5 not implemented")
    }

    /// IDL `Device_5::set_pipe_config_5`
    fn set_pipe_config_5(&mut self, a0: Vec<PipeConfig>, a1: ClntIdent) -> Result<(), DevFailed> {
        unimplemented!("Device_5::set_pipe_config_5 not implemented")
    }

    /// IDL `Device_5::write_pipe_5`
    fn write_pipe_5(&mut self, a0: DevPipeData, a1: ClntIdent) -> Result<(), DevFailed> {
        unimplemented!("Device_5::write_pipe_5 not implemented")
    }

    /// IDL `Device_5::write_read_attributes_5`
    fn write_read_attributes_5(
        &mut self,
        a0: Vec<AttributeValue_4>,
        a1: Vec<String>,
        a2: ClntIdent,
    ) -> Result<Vec<AttributeValue_5>, DevFailed> {
        unimplemented!("Device_5::write_read_attributes_5 not implemented")
    }

    /// IDL `Device_5::write_read_pipe_5`
    fn write_read_pipe_5(
        &mut self,
        a0: DevPipeData,
        a1: ClntIdent,
    ) -> Result<DevPipeData, DevFailed> {
        unimplemented!("Device_5::write_read_pipe_5 not implemented")
    }
}

/// Decode args, call the matching `Device_5` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device_5<D: Device_5>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "get_attribute_config_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.get_attribute_config_5(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "get_pipe_config_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.get_pipe_config_5(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attribute_history_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <i32 as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attribute_history_5(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_attributes_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <DevSource as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a2 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_attributes_5(a0, a1, a2) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "read_pipe_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.read_pipe_5(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "set_attribute_config_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeConfig_5> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.set_attribute_config_5(a0, a1) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "set_pipe_config_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<PipeConfig> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.set_pipe_config_5(a0, a1) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_pipe_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <DevPipeData as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_pipe_5(a0, a1) {
                Ok(()) => Dispatch::Reply(Vec::new()),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_read_attributes_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <Vec<AttributeValue_4> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <Vec<String> as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a2 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_read_attributes_5(a0, a1, a2) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "write_read_pipe_5" => {
            let mut r = CdrReader::new(body);
            let a0 = match <DevPipeData as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            let a1 = match <ClntIdent as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.write_read_pipe_5(a0, a1) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        other => dispatch_Device_4(dev, other, body),
    }
}

pub trait Device_6: Device_5 {
    /// IDL `Device_6::info_6`
    fn info_6(&mut self) -> Result<DevInfo_6, DevFailed> {
        unimplemented!("Device_6::info_6 not implemented")
    }
}

/// Decode args, call the matching `Device_6` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device_6<D: Device_6>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "info_6" => {
            let mut r = CdrReader::new(body);
            match dev.info_6() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        other => dispatch_Device_5(dev, other, body),
    }
}

pub trait Device_7: Device_6 {
    /// IDL `Device_7::command_list_query_7`
    fn command_list_query_7(&mut self) -> Result<Vec<DevCmdInfo_7>, DevFailed> {
        unimplemented!("Device_7::command_list_query_7 not implemented")
    }

    /// IDL `Device_7::command_query_7`
    fn command_query_7(&mut self, a0: String) -> Result<DevCmdInfo_7, DevFailed> {
        unimplemented!("Device_7::command_query_7 not implemented")
    }
}

/// Decode args, call the matching `Device_7` method, encode the reply; names
/// not introduced here delegate up the inherits chain.
pub fn dispatch_Device_7<D: Device_7>(dev: &mut D, op: &str, body: &[u8]) -> Dispatch {
    match op {
        "command_list_query_7" => {
            let mut r = CdrReader::new(body);
            match dev.command_list_query_7() {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        "command_query_7" => {
            let mut r = CdrReader::new(body);
            let a0 = match <String as Cdr>::cdr_decode(&mut r) {
                Ok(v) => v,
                Err(e) => return Dispatch::Malformed(e),
            };
            match dev.command_query_7(a0) {
                Ok(ret) => Dispatch::Reply(encode_reply(&ret)),
                Err(f) => Dispatch::Fault(encode_reply(&f)),
            }
        }
        other => dispatch_Device_6(dev, other, body),
    }
}
