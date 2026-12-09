//! Shared registered GIOP dispatch, independent of the byte stream. The generated canonical
//! projections handle versioned carriers; this adapter handles batch and exception semantics.

use std::net::SocketAddr;

use tango_cdr::{ByteOrder, Cdr, CdrReader, CdrWriter, DecodeError};
use tango_giop::giop::Version;

use tango_types::canonical::{self, Attribute, AttributeConfig, ProjectError};
use tango_types::generated::{
    AttributeConfig as ConfigBase, AttributeConfig_3, AttributeConfig_5, AttributeValue,
    AttributeValue_3, AttributeValue_4, ClntIdent, DevCmdInfo, DevCmdInfo_2, DevFailed, DevSource,
    DispLevel, PipeConfig, TangoAny,
};

use crate::acceptor::{Dispatch, ParsedRequest, RequestLayout, RequestMeta, ServerConnection};
use crate::device_class::CommandSignature;
use crate::dispatch::{builtin_signature, dev_failed, BatchWriteError, WriteItem};
use crate::idl::facade::{Facade, TangoDevice};
use crate::idl::server::{Device, Device_2, Device_3, Device_5};
use crate::locking::{as_caller, Caller};
use crate::registry::{DeviceHandle, DeviceRegistry};

const MARSHAL: &str = "IDL:omg.org/CORBA/MARSHAL:1.0";
pub(crate) const DEVICE_REPO_ID: &str = "IDL:Tango/Device_5:1.0";
const BUILTIN_COMMANDS: [&str; 3] = ["Init", "State", "Status"];

pub(crate) fn dispatch_registered(
    conn: &mut ServerConnection,
    registry: &DeviceRegistry,
    request: ParsedRequest,
    layout: RequestLayout,
    peer: SocketAddr,
) {
    let dispatch = route_request(registry, &request, layout, peer);
    if !layout.response_expected {
        return;
    }
    // A reply has its own byte order. Generated bodies (including Any TypeCodes)
    // are little-endian, even when a client such as JTango sends big-endian requests.
    let meta = RequestMeta {
        order: ByteOrder::Little,
        ..request.meta
    };
    match dispatch {
        Ok(reply @ (Dispatch::Reply(_) | Dispatch::Fault(_))) => conn.submit_reply(meta, &reply),
        Ok(Dispatch::Malformed(_)) => conn.submit_system_exception(meta, MARSHAL),
        Ok(Dispatch::UnknownOp | Dispatch::UnsupportedCodec) => {
            conn.submit_system_exception(meta, "IDL:omg.org/CORBA/BAD_OPERATION:1.0");
        }
        Err(repository_id) => conn.submit_system_exception(meta, repository_id),
    }
}

fn route_request(
    registry: &DeviceRegistry,
    request: &ParsedRequest,
    layout: RequestLayout,
    peer: SocketAddr,
) -> Result<Dispatch, &'static str> {
    let device = registry
        .by_object_key(&request.object_key)
        .ok_or("IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0")?;
    if !matches!(
        request.meta.version,
        Version::V1_0 | Version::V1_1 | Version::V1_2
    ) {
        return Err(MARSHAL);
    }
    Ok(match request.operation.as_str() {
        "ping" => match device.ping() {
            Ok(()) => Dispatch::Reply(Vec::new()),
            Err(error) => dev_fault(error),
        },
        "_get_name" => Dispatch::Reply(encode(&device.name().to_owned())),
        "_non_existent" => Dispatch::Reply(encode(&false)),
        #[cfg(feature = "runner")]
        "_get_adm_name" => match registry.admin_name() {
            Some(name) => Dispatch::Reply(encode(&name.to_owned())),
            None => Dispatch::UnknownOp,
        },
        #[cfg(feature = "runner")]
        "info" => match registry.info(device.name()) {
            Some(info) => Dispatch::Reply(encode(info)),
            None => Dispatch::UnknownOp,
        },
        "_get_state" => outcome(device.state()),
        "_get_status" => outcome(device.status()),
        op => dispatch_facade(
            &device,
            op,
            &request.body,
            layout,
            request.meta.order,
            Some(peer),
        ),
    })
}

fn dispatch_facade(
    device: &DeviceHandle,
    op: &str,
    body: &[u8],
    layout: RequestLayout,
    order: ByteOrder,
    peer: Option<SocketAddr>,
) -> Dispatch {
    let caller = |id| peer.map(|peer| Caller::new(peer, id));
    let mut dev = Facade(RegisteredDevice(device));
    // GIOP 1.0/1.1 arguments use message-relative alignment. Rebase
    // arguments if needed before handing them to the offset-zero decoder.
    let offset = layout.body_offset % 8;
    let mut padded = Vec::new();
    let input = if offset == 0 {
        body
    } else {
        padded.resize(offset, 0);
        padded.extend_from_slice(body);
        &padded
    };
    let reader = || CdrReader {
        pos: offset,
        ..CdrReader::with_order(input, order)
    };
    let config_names = |r: &mut CdrReader<'_>| -> Result<Vec<String>, DecodeError> {
        let names = Vec::<String>::cdr_decode(r)?;
        Ok(match names.as_slice() {
            // JTango can send the newer token even with a legacy config call.
            [name] if matches!(name.as_str(), "All attributes" | "All attributes_3") => {
                device.attribute_names().to_vec()
            }
            _ => names,
        })
    };

    // Only advertise dispatch for operations backed by the runtime. In
    // particular, the generated facade's single-item defaults are not used
    // for batches, where one request must reach the worker as a unit.
    match op {
        "_is_a" => decode_and_call(reader(), |r| {
            let id = String::cdr_decode(r)?;
            Ok(Ok(matches!(
                id.as_str(),
                DEVICE_REPO_ID
                    | "IDL:Tango/Device_4:1.0"
                    | "IDL:Tango/Device_3:1.0"
                    | "IDL:Tango/Device_2:1.0"
                    | "IDL:Tango/Device:1.0"
                    | "IDL:omg.org/CORBA/Object:1.0"
            )))
        }),
        "command_inout" => decode_command_call(reader(), |r| {
            let command = String::cdr_decode(r)?;
            let input = TangoAny::cdr_decode(r)?;
            Ok(dev.command_inout(command, input))
        }),
        "command_inout_2" | "command_inout_4" => decode_command_call(reader(), |r| {
            let command = String::cdr_decode(r)?;
            let argin = TangoAny::cdr_decode(r)?;
            let source = DevSource::cdr_decode(r)?;
            let client = if op == "command_inout_4" {
                Some(ClntIdent::cdr_decode(r)?)
            } else {
                None
            };
            Ok(with_live_source(source, |source| match client {
                Some(client) => as_caller(caller(client), || device.command_inout(&command, argin)),
                None => dev.command_inout_2(command, argin, source),
            }))
        }),
        "command_list_query" => Dispatch::Reply(encode(&command_list(device).collect::<Vec<_>>())),
        "command_list_query_2" => Dispatch::Reply(encode(
            &command_list(device).map(command_info_2).collect::<Vec<_>>(),
        )),
        "command_query" => decode_and_call(reader(), |r| {
            Ok(command_query(device, &String::cdr_decode(r)?))
        }),
        "command_query_2" => decode_and_call(reader(), |r| {
            Ok(command_query(device, &String::cdr_decode(r)?).map(command_info_2))
        }),
        "get_pipe_config_5" => decode_and_call(reader(), |r| {
            let names = Vec::<String>::cdr_decode(r)?;
            // Device_5 clients such as Jive query the pipe list even on devices
            // that only expose commands and attributes.
            if let Some(name) = names.iter().find(|name| name.as_str() != "All pipes") {
                return Ok(Err(dev_failed(
                    "API_PipeNotFound",
                    format!("Pipe {name} not found"),
                )));
            }
            Ok(Ok(Vec::<PipeConfig>::new()))
        }),
        "get_attribute_config" => {
            decode_and_call(reader(), |r| Ok(dev.get_attribute_config(config_names(r)?)))
        }
        "get_attribute_config_2" => decode_and_call(reader(), |r| {
            Ok(dev.get_attribute_config_2(config_names(r)?))
        }),
        "get_attribute_config_3" => decode_and_call(reader(), |r| {
            Ok(dev.get_attribute_config_3(config_names(r)?))
        }),
        "get_attribute_config_5" => decode_and_call(reader(), |r| {
            Ok(dev.get_attribute_config_5(config_names(r)?))
        }),
        "set_attribute_config"
        | "set_attribute_config_3"
        | "set_attribute_config_4"
        | "set_attribute_config_5" => decode_dispatch(reader(), |r| {
            let values = match op {
                "set_attribute_config_5" => Vec::<AttributeConfig_5>::cdr_decode(r)?
                    .iter()
                    .map(canonical::lift_AttributeConfig_5)
                    .collect(),
                "set_attribute_config_3" | "set_attribute_config_4" => {
                    Vec::<AttributeConfig_3>::cdr_decode(r)?
                        .iter()
                        .map(canonical::lift_AttributeConfig_3)
                        .collect()
                }
                _ => Vec::<ConfigBase>::cdr_decode(r)?
                    .iter()
                    .map(canonical::lift_AttributeConfig)
                    .collect(),
            };
            let identity = if matches!(op, "set_attribute_config_4" | "set_attribute_config_5") {
                caller(ClntIdent::cdr_decode(r)?)
            } else {
                None
            };
            Ok(as_caller(identity, || device.set_attribute_configs(values))
                .map_or_else(dev_fault, |()| Dispatch::Reply(Vec::new())))
        }),
        "read_attributes" | "read_attributes_2" | "read_attributes_3" | "read_attributes_4"
        | "read_attributes_5" => decode_dispatch(reader(), |r| {
            let names = Vec::<String>::cdr_decode(r)?;
            let source = if op == "read_attributes" {
                DevSource::DEV
            } else {
                DevSource::cdr_decode(r)?
            };
            let carrier = match op {
                "read_attributes_3" => ReadCarrier::V3,
                "read_attributes_4" => ReadCarrier::V4,
                "read_attributes_5" => ReadCarrier::V5,
                _ => ReadCarrier::Base,
            };
            if matches!(carrier, ReadCarrier::V4 | ReadCarrier::V5) {
                ClntIdent::cdr_decode(r)?;
            }
            let result = with_live_source(source, |_| {
                device.read_attributes(names, !matches!(carrier, ReadCarrier::Base))
            });
            Ok(result.map_or_else(dev_fault, |values| encode_reads(&values, carrier)))
        }),
        "write_attributes" | "write_attributes_3" => decode_dispatch(reader(), |r| {
            let writes = Vec::<AttributeValue>::cdr_decode(r)?
                .into_iter()
                .map(|wire| match canonical::lift_AttributeValue(&wire) {
                    Ok(value) => WriteItem::Value(value),
                    Err(error) => WriteItem::Invalid(wire.name, project_fault(error)),
                })
                .collect();
            Ok(device
                .write_attributes(writes, op == "write_attributes_3")
                .map_or_else(write_fault, |()| Dispatch::Reply(Vec::new())))
        }),
        "write_attributes_4" | "write_read_attributes_4" | "write_read_attributes_5" => {
            decode_dispatch(reader(), |r| {
                let writes = Vec::<AttributeValue_4>::cdr_decode(r)?;
                let reads = match op {
                    "write_read_attributes_5" => Some(Vec::<String>::cdr_decode(r)?),
                    "write_read_attributes_4" => {
                        Some(writes.iter().map(|value| value.name.clone()).collect())
                    }
                    _ => None,
                };
                let identity = caller(ClntIdent::cdr_decode(r)?);
                let writes = writes
                    .iter()
                    .map(|wire| WriteItem::Value(canonical::lift_AttributeValue_4(wire)))
                    .collect();
                if let Some(reads) = reads {
                    let carrier = if op == "write_read_attributes_5" {
                        ReadCarrier::V5
                    } else {
                        ReadCarrier::V4
                    };
                    Ok(
                        as_caller(identity, || device.write_read_attributes(writes, reads))
                            .map_or_else(write_fault, |values| encode_reads(&values, carrier)),
                    )
                } else {
                    Ok(
                        as_caller(identity, || device.write_attributes(writes, true))
                            .map_or_else(write_fault, |()| Dispatch::Reply(Vec::new())),
                    )
                }
            })
        }
        _ => Dispatch::UnknownOp,
    }
}

fn command_list(device: &DeviceHandle) -> impl Iterator<Item = DevCmdInfo> + '_ {
    let builtins = BUILTIN_COMMANDS
        .into_iter()
        .filter_map(|name| builtin_signature(name).map(|signature| (name, signature)));
    let mut commands: Vec<_> = device
        .declared_command_signatures()
        .filter(|(name, _)| builtin_signature(name).is_none())
        .chain(builtins)
        .collect();
    commands.sort_unstable_by_key(|&(name, _)| name);
    commands
        .into_iter()
        .map(|(name, signature)| command_info(name, signature))
}

fn command_query(device: &DeviceHandle, name: &str) -> Result<DevCmdInfo, DevFailed> {
    let name = BUILTIN_COMMANDS
        .into_iter()
        .find(|builtin| name.eq_ignore_ascii_case(builtin))
        .unwrap_or(name);
    let signature = device.command_signature(name)?.ok_or_else(|| {
        dev_failed(
            "API_NotSupportedFeature",
            format!("Command {name} has no declared signature"),
        )
    })?;
    Ok(command_info(name, signature))
}

fn command_info(name: &str, signature: CommandSignature) -> DevCmdInfo {
    DevCmdInfo {
        cmd_name: name.to_owned(),
        cmd_tag: 0,
        in_type: signature.in_type,
        out_type: signature.out_type,
        in_type_desc: String::new(),
        out_type_desc: match name {
            "Init" => "Reinitialize this device instance".into(),
            _ => String::new(),
        },
    }
}

fn command_info_2(info: DevCmdInfo) -> DevCmdInfo_2 {
    DevCmdInfo_2 {
        cmd_name: info.cmd_name,
        level: DispLevel::OPERATOR,
        cmd_tag: info.cmd_tag,
        in_type: info.in_type,
        out_type: info.out_type,
        in_type_desc: info.in_type_desc,
        out_type_desc: info.out_type_desc,
    }
}

fn with_live_source<T>(
    source: DevSource,
    call: impl FnOnce(DevSource) -> Result<T, DevFailed>,
) -> Result<T, DevFailed> {
    match source {
        DevSource::DEV | DevSource::CACHE_DEV => call(DevSource::DEV),
        DevSource::CACHE => Err(dev_failed(
            "API_NotSupportedFeature",
            "No polling cache is configured in this runtime",
        )),
    }
}

fn decode_dispatch(
    mut r: CdrReader<'_>,
    call: impl FnOnce(&mut CdrReader<'_>) -> Result<Dispatch, DecodeError>,
) -> Dispatch {
    call(&mut r).unwrap_or_else(Dispatch::Malformed)
}

fn decode_and_call<T: Cdr>(
    r: CdrReader<'_>,
    call: impl FnOnce(&mut CdrReader<'_>) -> Result<Result<T, DevFailed>, DecodeError>,
) -> Dispatch {
    decode_dispatch(r, |r| call(r).map(outcome))
}

fn decode_command_call(
    r: CdrReader<'_>,
    call: impl FnOnce(&mut CdrReader<'_>) -> Result<Result<TangoAny, DevFailed>, DecodeError>,
) -> Dispatch {
    decode_dispatch(r, |r| call(r).map(command_outcome))
}

fn command_outcome(result: Result<TangoAny, DevFailed>) -> Dispatch {
    match result {
        Ok(TangoAny::DevLong(value)) => {
            // Stock PyTango extracts a primitive tk_long but not the DevLong
            // alias from command replies. The Tango command type is unchanged.
            let mut writer = CdrWriter::new();
            writer.u32(3); // CORBA tk_long
            value.cdr_encode(&mut writer);
            Dispatch::Reply(writer.into_bytes())
        }
        Ok(TangoAny::DevString(value)) => {
            // cppTango's DeviceData expects tk_string, not a DevString alias.
            let mut writer = CdrWriter::new();
            writer.u32(18); // CORBA tk_string
            writer.u32(0); // unbounded string
            value.cdr_encode(&mut writer);
            Dispatch::Reply(writer.into_bytes())
        }
        result => outcome(result),
    }
}

#[derive(Clone, Copy)]
enum ReadCarrier {
    Base,
    V3,
    V4,
    V5,
}

fn encode_reads(values: &[Attribute], carrier: ReadCarrier) -> Dispatch {
    fn project<T: Cdr>(
        values: &[Attribute],
        f: impl Fn(&Attribute) -> Result<T, ProjectError>,
    ) -> Dispatch {
        outcome(
            values
                .iter()
                .map(f)
                .collect::<Result<Vec<_>, _>>()
                .map_err(project_fault),
        )
    }
    match carrier {
        ReadCarrier::Base => project(values, canonical::project_AttributeValue),
        ReadCarrier::V3 => project(values, |value| {
            if value.err_list.is_empty() {
                canonical::project_AttributeValue_3(value)
            } else {
                // IDL 3 has an error list but its payload is an Any, not the
                // union introduced by IDL 4. A failed slot carries an empty Any.
                Ok(AttributeValue_3 {
                    value: TangoAny::DevVoid,
                    quality: value.quality.clone(),
                    time: value.time.clone(),
                    name: value.name.clone(),
                    r_dim: value.r_dim.clone(),
                    w_dim: value.w_dim.clone(),
                    err_list: value.err_list.clone(),
                })
            }
        }),
        ReadCarrier::V4 => project(values, canonical::project_AttributeValue_4),
        ReadCarrier::V5 => project(values, canonical::project_AttributeValue_5),
    }
}

fn project_fault(error: ProjectError) -> DevFailed {
    match error {
        ProjectError::Unresolved(field) => dev_failed(
            "API_UnresolvedCanonicalField",
            format!("Canonical field {field} is unresolved for this attribute version"),
        ),
        ProjectError::Unmappable(message) => dev_failed("API_UnmappableCanonicalValue", message),
    }
}

fn user_fault(repository_id: &str, error: &impl Cdr) -> Dispatch {
    let mut w = CdrWriter::new();
    w.string(repository_id);
    error.cdr_encode(&mut w);
    Dispatch::Fault(w.into_bytes())
}

fn dev_fault(error: DevFailed) -> Dispatch {
    user_fault("IDL:Tango/DevFailed:1.0", &error)
}

fn write_fault(error: BatchWriteError) -> Dispatch {
    match error {
        BatchWriteError::Request(error) => dev_fault(error),
        BatchWriteError::Items(error) => user_fault("IDL:Tango/MultiDevFailed:1.0", &error),
    }
}

fn encode<T: Cdr>(value: &T) -> Vec<u8> {
    let mut w = CdrWriter::new();
    value.cdr_encode(&mut w);
    w.into_bytes()
}

fn outcome<T: Cdr>(result: Result<T, DevFailed>) -> Dispatch {
    match result {
        Ok(value) => Dispatch::Reply(encode(&value)),
        Err(error) => dev_fault(error),
    }
}

struct RegisteredDevice<'a>(&'a DeviceHandle);

impl TangoDevice for RegisteredDevice<'_> {
    fn command_inout(&mut self, command: &str, argin: TangoAny) -> Result<TangoAny, DevFailed> {
        self.0.command_inout(command, argin)
    }

    fn read_attribute(&mut self, name: &str) -> Result<Attribute, DevFailed> {
        self.0.read_attribute(name)
    }

    fn read_attribute_config(&mut self, name: &str) -> Result<AttributeConfig, DevFailed> {
        self.0.read_attribute_config(name)
    }

    fn write_attribute(&mut self, value: &Attribute) -> Result<(), DevFailed> {
        self.0.write_attribute(value)
    }

    fn write_attribute_config(&mut self, value: &AttributeConfig) -> Result<(), DevFailed> {
        self.0.set_attribute_configs(vec![value.clone()])
    }

    fn write_read_attribute(&mut self, value: &Attribute) -> Result<Attribute, DevFailed> {
        self.0.write_read_attribute(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attribute::TypedAttribute;
    use crate::device::DeviceImpl;
    use crate::device_class::{CommandSpec, DeviceClassSpec};
    use crate::registry::{DeviceRegistration, DeviceRuntime};
    use std::sync::{Arc, Mutex};
    use tango_types::generated::{
        AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, MultiDevFailed, TimeVal,
    };

    #[test]
    fn command_string_reply_uses_the_stock_unbounded_string_typecode() {
        let Dispatch::Reply(body) = command_outcome(Ok(TangoAny::DevString("db".into()))) else {
            panic!("expected a command reply");
        };
        assert_eq!(body, [18, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, b'd', b'b', 0]);
        assert_eq!(
            TangoAny::cdr_decode(&mut CdrReader::new(&body)),
            Ok(TangoAny::DevString("db".into()))
        );
    }

    #[derive(Default)]
    struct TestDevice {
        value: i32,
        calls: Arc<Mutex<Vec<&'static str>>>,
    }

    impl DeviceImpl for TestDevice {
        fn always_executed_hook(&mut self) -> Result<(), DevFailed> {
            self.calls.lock().unwrap().push("hook");
            Ok(())
        }
    }

    fn test_device() -> (DeviceRuntime, DeviceHandle, Arc<Mutex<Vec<&'static str>>>) {
        let mut runtime = DeviceRuntime::new();
        let device = TestDevice::default();
        let calls = device.calls.clone();
        let class = DeviceClassSpec::new()
            .attribute(
                "value",
                TypedAttribute::scalar(|d: &mut TestDevice| {
                    d.calls.lock().unwrap().push("read");
                    d.value
                })
                .with_setter(|d, v| {
                    d.calls.lock().unwrap().push("write");
                    d.value = v;
                }),
            )
            .command(
                "GetLong",
                CommandSpec::typed(|_: &mut TestDevice, ()| Ok(-42_i32)),
            );
        runtime
            .register_class(
                class,
                vec![DeviceRegistration::new("test/dev/1", b"test", device)],
            )
            .unwrap();
        let handle = runtime.registry().by_name("test/dev/1").unwrap();
        (runtime, handle, calls)
    }

    fn request(device: &DeviceHandle, op: &str, body: impl FnOnce(&mut CdrWriter)) -> Dispatch {
        let mut writer = CdrWriter::new();
        body(&mut writer);
        dispatch_facade(
            device,
            op,
            &writer.buf,
            RequestLayout {
                body_offset: 0,
                response_expected: true,
            },
            ByteOrder::Little,
            None,
        )
    }

    #[test]
    fn scalar_long_command_replies_use_primitive_typecode() {
        let (runtime, device, _) = test_device();
        for op in ["command_inout", "command_inout_2", "command_inout_4"] {
            let Dispatch::Reply(body) = request(&device, op, |writer| {
                "GetLong".to_owned().cdr_encode(writer);
                TangoAny::DevVoid.cdr_encode(writer);
                if op != "command_inout" {
                    DevSource::DEV.cdr_encode(writer);
                }
                if op == "command_inout_4" {
                    ClntIdent::CPP(42).cdr_encode(writer);
                }
            }) else {
                panic!("expected a successful {op} reply");
            };
            assert_eq!(body, [3, 0, 0, 0, 214, 255, 255, 255]);
        }
        runtime.shutdown().unwrap();
    }

    #[test]
    fn legacy_reads_use_request_faults_or_per_item_errors_as_the_carrier_allows() {
        let (runtime, device, _calls) = test_device();
        let names = vec!["missing".to_owned(), "value".to_owned()];
        let Dispatch::Fault(body) = request(&device, "read_attributes", |w| names.cdr_encode(w))
        else {
            panic!("base attributes cannot carry an item error");
        };
        let mut reader = CdrReader::new(&body);
        assert_eq!(reader.string().unwrap(), "IDL:Tango/DevFailed:1.0");
        assert_eq!(
            DevFailed::cdr_decode(&mut reader).unwrap().errors[0].reason,
            "API_AttrNotFound"
        );

        let Dispatch::Reply(body) = request(&device, "read_attributes_3", |w| {
            names.cdr_encode(w);
            DevSource::DEV.cdr_encode(w);
        }) else {
            panic!("IDL 3 carries the failed slot");
        };
        let got = Vec::<AttributeValue_3>::cdr_decode(&mut CdrReader::new(&body)).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].name, "missing");
        assert_eq!(got[0].quality, AttrQuality::ATTR_INVALID);
        assert_eq!(got[0].value, TangoAny::DevVoid);
        assert_eq!(got[0].err_list[0].reason, "API_AttrNotFound");
        assert_eq!(got[1].value, TangoAny::DevVarLongArray(vec![0]));
        runtime.shutdown().unwrap();
    }

    #[test]
    fn write_read_keeps_successful_writes_but_skips_reads_on_write_failure() {
        let (runtime, device, calls) = test_device();
        let write = |name: &str, value| AttributeValue_4 {
            name: name.into(),
            value: AttrValUnion::ATT_LONG(vec![value]),
            quality: AttrQuality::ATTR_VALID,
            time: TimeVal {
                tv_sec: 0,
                tv_usec: 0,
                tv_nsec: 0,
            },
            data_format: AttrDataFormat::SCALAR,
            r_dim: AttributeDim { dim_x: 0, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            err_list: vec![],
        };
        let Dispatch::Fault(body) = request(&device, "write_read_attributes_5", |w| {
            vec![write("missing", 7), write("value", 42), write("other", 8)].cdr_encode(w);
            vec!["value".to_owned()].cdr_encode(w);
            ClntIdent::CPP(1).cdr_encode(w);
        }) else {
            panic!("expected errors for both missing writes");
        };
        let mut reader = CdrReader::new(&body);
        assert_eq!(reader.string().unwrap(), "IDL:Tango/MultiDevFailed:1.0");
        let failed = MultiDevFailed::cdr_decode(&mut reader).unwrap();
        assert_eq!(
            failed
                .errors
                .iter()
                .map(|e| (e.name.as_str(), e.index_in_call))
                .collect::<Vec<_>>(),
            [("missing", 0), ("other", 2)]
        );
        assert_eq!(*calls.lock().unwrap(), ["hook", "write"]);
        assert_eq!(
            device.read_attribute("value").unwrap().value,
            AttrValUnion::ATT_LONG(vec![42])
        );
        runtime.shutdown().unwrap();
    }
}
