use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use tango_cdr::{ByteOrder, Cdr, CdrWriter};
use tango_giop::giop::{self, Version};
use tango_server::attribute::LongAttribute;
use tango_server::blocking::serve_registered_conn;
use tango_server::device::DeviceImpl;
use tango_server::device_class::{CommandSignature, CommandSpec, DeviceClassSpec};
use tango_server::registry::{DeviceRegistration, DeviceRuntime};
use tango_types::generated::{
    AttrDataFormat, AttrWriteType, AttributeConfig, AttributeConfig_2, AttributeConfig_3,
    AttributeConfig_5, DevCmdInfo, DevCmdInfo_2, DevFailed, DispLevel, PipeConfig, TangoAny,
};

const KEY: &[u8] = b"count";

struct Counter(i32);
impl DeviceImpl for Counter {}

#[test]
fn registered_giop_serves_jtango_metadata() {
    let class = DeviceClassSpec::new()
        .command(
            "GetCount",
            CommandSpec::void_to_long_array(|d: &mut Counter| Ok(vec![d.0])),
        )
        .command(
            "Increment",
            CommandSpec::void_to_long_array(|d: &mut Counter| {
                d.0 += 1;
                Ok(vec![d.0])
            }),
        )
        .command("Untyped", CommandSpec::new(|_, arg| Ok(arg)))
        // The runtime's case-insensitive built-in takes precedence over this declaration.
        .command(
            "sTaTe",
            CommandSpec::new(|_, _| unreachable!())
                .with_signature(CommandSignature::VOID_TO_LONG_ARRAY),
        )
        .scalar_long_attribute(
            "count",
            LongAttribute::from_value(|d: &mut Counter| d.0).with_setter(|d, count| d.0 = count),
        )
        .scalar_long_attribute("other", LongAttribute::from_value(|_: &mut Counter| 1));
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            class,
            vec![DeviceRegistration::new("sys/counter/1", KEY, Counter(42))],
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    for socket in [&client, &stream] {
        let deadline = Some(Duration::from_secs(3));
        socket.set_read_timeout(deadline).unwrap();
        socket.set_write_timeout(deadline).unwrap();
    }
    let registry = runtime.registry();
    let server = thread::spawn(move || serve_registered_conn(stream, &registry));

    let expected = [
        ("GetCount", 0, 11),
        ("Increment", 0, 11),
        ("Init", 0, 0),
        ("State", 0, 19),
        ("Status", 0, 8),
    ];
    let legacy: Vec<DevCmdInfo> =
        call(&mut client, Version::V1_0, "command_list_query", |_| {}).unwrap();
    let current: Vec<DevCmdInfo_2> = call_in_order(
        &mut client,
        Version::V1_2,
        ByteOrder::Big,
        "command_list_query_2",
        |_| {},
    )
    .unwrap();
    assert_eq!(
        legacy
            .iter()
            .map(|c| (c.cmd_name.as_str(), c.in_type, c.out_type))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        current
            .iter()
            .map(|c| (c.cmd_name.as_str(), c.in_type, c.out_type))
            .collect::<Vec<_>>(),
        expected
    );
    assert!(current.iter().all(|c| c.level == DispLevel::OPERATOR));

    let lookup: DevCmdInfo = call(&mut client, Version::V1_0, "command_query", |w| {
        w.string("GetCount")
    })
    .unwrap();
    assert_eq!(lookup, legacy[0]);
    let lookup: DevCmdInfo_2 = call_in_order(
        &mut client,
        Version::V1_1,
        ByteOrder::Big,
        "command_query_2",
        |w| w.string("state"),
    )
    .unwrap();
    assert_eq!(lookup, current[3]);
    let init = call::<TangoAny>(&mut client, Version::V1_2, "command_inout", |w| {
        w.string("Init");
        TangoAny::DevVoid.cdr_encode(w);
    })
    .unwrap();
    assert_eq!(init, TangoAny::DevVoid);
    let count: TangoAny = call_in_order(
        &mut client,
        Version::V1_2,
        ByteOrder::Big,
        "command_inout",
        |w| {
            w.string("GetCount");
            // Generated Any TypeCodes are little-endian; write tk_void in request order.
            w.u32(1);
        },
    )
    .unwrap();
    assert_eq!(count, TangoAny::DevVarLongArray(vec![42]));
    for (name, reason) in [
        ("Untyped", "API_NotSupportedFeature"),
        ("Missing", "API_CommandNotFound"),
    ] {
        let err = call::<DevCmdInfo_2>(&mut client, Version::V1_2, "command_query_2", |w| {
            w.string(name)
        })
        .unwrap_err();
        assert_eq!(err.errors[0].reason, reason);
    }

    macro_rules! assert_all {
        ($wire:ty, $op:literal, $version:expr, $order:expr, $token:literal) => {{
            let configs: Vec<$wire> = call_in_order(&mut client, $version, $order, $op, |w| {
                vec![$token.to_owned()].cdr_encode(w);
            })
            .unwrap();
            assert_eq!(
                configs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
                ["count", "other"]
            );
            assert_eq!(configs[0].data_type, 3);
            assert_eq!(configs[0].data_format, AttrDataFormat::SCALAR);
            assert_eq!(configs[0].writable, AttrWriteType::READ_WRITE);
            assert_eq!(configs[1].writable, AttrWriteType::READ);
        }};
    }
    assert_all!(
        AttributeConfig,
        "get_attribute_config",
        Version::V1_0,
        ByteOrder::Little,
        "All attributes"
    );
    assert_all!(
        AttributeConfig_2,
        "get_attribute_config_2",
        Version::V1_1,
        ByteOrder::Big,
        "All attributes_3"
    );
    assert_all!(
        AttributeConfig_3,
        "get_attribute_config_3",
        Version::V1_2,
        ByteOrder::Little,
        "All attributes"
    );
    assert_all!(
        AttributeConfig_5,
        "get_attribute_config_5",
        Version::V1_2,
        ByteOrder::Big,
        "All attributes_3"
    );

    let explicit: Vec<AttributeConfig_5> =
        call(&mut client, Version::V1_2, "get_attribute_config_5", |w| {
            vec!["other".to_owned(), "count".to_owned()].cdr_encode(w);
        })
        .unwrap();
    assert_eq!(
        explicit.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["other", "count"]
    );
    let missing =
        call::<Vec<AttributeConfig_5>>(&mut client, Version::V1_2, "get_attribute_config_5", |w| {
            vec!["missing".to_owned()].cdr_encode(w);
        })
        .unwrap_err();
    assert_eq!(missing.errors[0].reason, "API_AttrNotFound");

    // Jive's Test Device panel sends this request on every IDL 5 device.
    let pipes: Vec<PipeConfig> = call_in_order(
        &mut client,
        Version::V1_2,
        ByteOrder::Big,
        "get_pipe_config_5",
        |w| vec!["All pipes".to_owned()].cdr_encode(w),
    )
    .unwrap();
    assert!(pipes.is_empty());
    let missing_pipe =
        call::<Vec<PipeConfig>>(&mut client, Version::V1_2, "get_pipe_config_5", |w| {
            vec!["missing".to_owned()].cdr_encode(w);
        })
        .unwrap_err();
    assert_eq!(missing_pipe.errors[0].reason, "API_PipeNotFound");

    drop(client);
    server.join().unwrap().unwrap();
    runtime.shutdown().unwrap();
}

fn call<T: Cdr>(
    client: &mut TcpStream,
    version: Version,
    operation: &str,
    args: impl FnOnce(&mut CdrWriter),
) -> Result<T, DevFailed> {
    call_in_order(client, version, ByteOrder::Little, operation, args)
}

fn call_in_order<T: Cdr>(
    client: &mut TcpStream,
    version: Version,
    order: ByteOrder,
    operation: &str,
    args: impl FnOnce(&mut CdrWriter),
) -> Result<T, DevFailed> {
    client
        .write_all(&giop::encode_request(
            version, order, 1, KEY, operation, args,
        ))
        .unwrap();
    let mut bytes = vec![0; giop::MSG_HEADER_SIZE];
    client.read_exact(&mut bytes).unwrap();
    let header = giop::parse_message_header(&bytes).unwrap();
    assert!(header.size < 4096);
    bytes.resize(giop::MSG_HEADER_SIZE + header.size as usize, 0);
    client
        .read_exact(&mut bytes[giop::MSG_HEADER_SIZE..])
        .unwrap();
    let reply = giop::parse_reply(&bytes).unwrap();
    assert_eq!(reply.request_id, 1);
    assert_eq!(reply.header.version, version);
    assert_eq!(reply.header.order, ByteOrder::Little);
    let mut body = reply.body_reader(&bytes);
    match reply.reply_status {
        giop::NO_EXCEPTION => Ok(T::cdr_decode(&mut body).unwrap()),
        giop::USER_EXCEPTION => {
            assert_eq!(body.string().unwrap(), "IDL:Tango/DevFailed:1.0");
            Err(DevFailed::cdr_decode(&mut body).unwrap())
        }
        status => panic!("{operation} returned GIOP reply status {status}"),
    }
}
