use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, ThreadId};

use tango_server::attribute::LongAttribute;
use tango_server::device::DeviceImpl;
use tango_server::device_class::{CommandSignature, CommandSpec, DeviceClassSpec, SerialModel};
use tango_server::registry::{DeviceHandle, DeviceRegistration, DeviceRuntime};
use tango_types::generated::{AttrValUnion, DevError, DevFailed, ErrSeverity, TangoAny};

const FIRST: &str = "test/runtime/first";
const SECOND: &str = "test/runtime/second";
const THIRD: &str = "test/runtime/third";
const FIRST_KEY: &[u8] = &[0xff, 0x00, 0x80];
const SECOND_KEY: &[u8] = &[0xff, 0x00, 0x81];
const THIRD_KEY: &[u8] = b"third";

#[test]
fn a_single_iiop_connection_routes_each_request_by_its_object_key() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;
    use tango_cdr::ByteOrder;
    use tango_giop::giop;

    let log = Arc::default();
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            DeviceClassSpec::new(),
            vec![
                lifecycle_device(FIRST, FIRST_KEY, &log, false),
                lifecycle_device(SECOND, SECOND_KEY, &log, false),
            ],
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    let deadline = Some(Duration::from_secs(3));
    client.set_read_timeout(deadline).unwrap();
    client.set_write_timeout(deadline).unwrap();
    stream.set_read_timeout(deadline).unwrap();
    stream.set_write_timeout(deadline).unwrap();
    let registry = runtime.registry();
    let server =
        thread::spawn(move || tango_server::blocking::serve_registered_conn(stream, &registry));

    for (id, (key, device)) in [
        (FIRST_KEY, Some(FIRST)),
        (THIRD_KEY, None),
        (SECOND_KEY, Some(SECOND)),
    ]
    .into_iter()
    .enumerate()
    {
        let id = (id + 1) as u32;
        client
            .write_all(&giop::encode_request(
                giop::Version::V1_2,
                ByteOrder::Little,
                id,
                key,
                "_get_name",
                |_| {},
            ))
            .unwrap();
        let mut bytes = vec![0; giop::MSG_HEADER_SIZE];
        client.read_exact(&mut bytes).unwrap();
        let header = giop::parse_message_header(&bytes).unwrap();
        assert!(header.size < 1024);
        bytes.resize(giop::MSG_HEADER_SIZE + header.size as usize, 0);
        client
            .read_exact(&mut bytes[giop::MSG_HEADER_SIZE..])
            .unwrap();
        let reply = giop::parse_reply(&bytes).unwrap();
        assert_eq!(reply.request_id, id);
        let value = reply.body_reader(&bytes).string().unwrap();
        if let Some(device) = device {
            assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
            assert_eq!(value, device);
        } else {
            assert_eq!(reply.reply_status, giop::SYSTEM_EXCEPTION);
            assert_eq!(value, "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0");
        }
    }
    drop(client);
    server.join().unwrap().unwrap();
    runtime.shutdown().unwrap();
}

fn fixture_error(reason: &str) -> DevFailed {
    DevFailed {
        errors: vec![DevError {
            reason: reason.into(),
            severity: ErrSeverity::ERR,
            desc: "Error returned by the device callback".into(),
            origin: "runtime test device".into(),
        }],
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LifecycleEvent {
    Init(&'static str),
    Delete(&'static str),
}
use LifecycleEvent::{Delete, Init};

type LifecycleLog = Arc<Mutex<Vec<LifecycleEvent>>>;

struct LifecycleDevice {
    name: &'static str,
    log: LifecycleLog,
    fail_init: bool,
}

impl DeviceImpl for LifecycleDevice {
    fn init_device(&mut self) -> Result<(), DevFailed> {
        self.log.lock().unwrap().push(Init(self.name));
        if self.fail_init {
            return Err(fixture_error("Test_InitFailed"));
        }
        Ok(())
    }

    fn delete_device(&mut self) -> Result<(), DevFailed> {
        self.log.lock().unwrap().push(Delete(self.name));
        Ok(())
    }
}

fn lifecycle_device(
    name: &'static str,
    key: &[u8],
    log: &LifecycleLog,
    fail_init: bool,
) -> DeviceRegistration<LifecycleDevice> {
    DeviceRegistration::new(
        name,
        key,
        LifecycleDevice {
            name,
            log: log.clone(),
            fail_init,
        },
    )
}

#[test]
fn registration_completes_init_before_return_and_shutdown_deletes() {
    let log = LifecycleLog::default();
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            DeviceClassSpec::new(),
            vec![lifecycle_device(FIRST, FIRST_KEY, &log, false)],
        )
        .unwrap();

    assert_eq!(*log.lock().unwrap(), [Init(FIRST)]);
    let device = runtime.registry().by_name(FIRST).unwrap();
    device.ping().unwrap();

    runtime.shutdown().unwrap();
    assert_eq!(*log.lock().unwrap(), [Init(FIRST), Delete(FIRST)]);
    assert_eq!(
        device.ping().unwrap_err().errors[0].reason,
        "API_DeviceNotAvailable"
    );
}

#[test]
fn failed_init_rolls_back_successful_inits_and_publishes_no_routes() {
    for model in [SerialModel::ByClass, SerialModel::ByDevice] {
        let log = LifecycleLog::default();
        let mut runtime = DeviceRuntime::new();
        let error = runtime
            .register_class(
                DeviceClassSpec::new().serialization(model),
                vec![
                    lifecycle_device(FIRST, FIRST_KEY, &log, false),
                    lifecycle_device(SECOND, SECOND_KEY, &log, true),
                    lifecycle_device(THIRD, THIRD_KEY, &log, false),
                ],
            )
            .unwrap_err();

        assert_eq!(error, fixture_error("Test_InitFailed"), "{model:?}");
        assert_eq!(
            *log.lock().unwrap(),
            [Init(FIRST), Init(SECOND), Delete(FIRST)],
            "{model:?}"
        );
        let registry = runtime.registry();
        for (name, key) in [(FIRST, FIRST_KEY), (SECOND, SECOND_KEY), (THIRD, THIRD_KEY)] {
            assert!(registry.by_name(name).is_none(), "{model:?}: {name}");
            assert!(registry.by_object_key(key).is_none(), "{model:?}: {key:?}");
        }
    }
}

#[test]
fn duplicate_names_and_keys_are_rejected_before_any_init_in_the_batch() {
    let log = LifecycleLog::default();
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            DeviceClassSpec::new(),
            vec![lifecycle_device(THIRD, THIRD_KEY, &log, false)],
        )
        .unwrap();

    for (name, key, reason) in [
        (FIRST, SECOND_KEY, "API_DuplicateDeviceName"),
        (SECOND, FIRST_KEY, "API_DuplicateObjectKey"),
        (THIRD, SECOND_KEY, "API_DuplicateDeviceName"),
        (SECOND, THIRD_KEY, "API_DuplicateObjectKey"),
    ] {
        let error = runtime
            .register_class(
                DeviceClassSpec::new(),
                vec![
                    lifecycle_device(FIRST, FIRST_KEY, &log, false),
                    lifecycle_device(name, key, &log, false),
                ],
            )
            .unwrap_err();
        assert_eq!(error.errors[0].reason, reason);
        assert_eq!(*log.lock().unwrap(), [Init(THIRD)]);
    }

    let registry = runtime.registry();
    assert!(registry.by_name(FIRST).is_none());
    assert!(registry.by_name(SECOND).is_none());
    assert!(registry.by_object_key(FIRST_KEY).is_none());
    assert!(registry.by_object_key(SECOND_KEY).is_none());
    registry.by_name(THIRD).unwrap().ping().unwrap();
    registry.by_object_key(THIRD_KEY).unwrap().ping().unwrap();
}

struct Counter(i32);
impl DeviceImpl for Counter {}

fn counter_class() -> DeviceClassSpec<Counter> {
    DeviceClassSpec::new()
        .command(
            "Increment",
            CommandSpec::void_to_long_array(|device: &mut Counter| {
                device.0 += 1;
                Ok(vec![device.0])
            }),
        )
        .scalar_long_attribute(
            "count",
            LongAttribute::new(|device: &mut Counter| Ok(device.0.into())),
        )
}

fn increment(device: &DeviceHandle) -> TangoAny {
    device
        .command_inout("Increment", TangoAny::DevVoid)
        .unwrap()
}

fn count(device: &DeviceHandle) -> AttrValUnion {
    device.read_attribute("count").unwrap().value
}

#[test]
fn name_and_binary_key_share_state_without_sharing_other_devices_state() {
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            counter_class().serialization(SerialModel::ByClass),
            vec![
                DeviceRegistration::new(FIRST, FIRST_KEY, Counter(10)),
                DeviceRegistration::new(SECOND, SECOND_KEY, Counter(20)),
            ],
        )
        .unwrap();

    let registry = runtime.registry();
    let first_by_name = registry.by_name(FIRST).unwrap();
    let first_by_key = registry.by_object_key(FIRST_KEY).unwrap();
    let second = registry.by_object_key(SECOND_KEY).unwrap();

    assert_eq!(
        increment(&first_by_name),
        TangoAny::DevVarLongArray(vec![11])
    );
    assert_eq!(count(&first_by_key), AttrValUnion::ATT_LONG(vec![11]));
    assert_eq!(
        increment(&first_by_key),
        TangoAny::DevVarLongArray(vec![12])
    );
    assert_eq!(count(&first_by_name), AttrValUnion::ATT_LONG(vec![12]));
    assert_eq!(increment(&second), TangoAny::DevVarLongArray(vec![21]));
    assert_eq!(count(&first_by_key), AttrValUnion::ATT_LONG(vec![12]));
}

fn callback_threads(model: SerialModel) -> [ThreadId; 3] {
    let (observed, threads) = mpsc::channel();
    let class = DeviceClassSpec::new().serialization(model).command(
        "ObserveThread",
        CommandSpec::new(move |_: &mut Counter, _| {
            observed.send(thread::current().id()).unwrap();
            Ok(TangoAny::DevVoid)
        }),
    );
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            class,
            vec![
                DeviceRegistration::new(FIRST, FIRST_KEY, Counter(0)),
                DeviceRegistration::new(SECOND, SECOND_KEY, Counter(0)),
            ],
        )
        .unwrap();

    let registry = runtime.registry();
    [FIRST, SECOND, FIRST].map(|name| {
        registry
            .by_name(name)
            .unwrap()
            .command_inout("ObserveThread", TangoAny::DevVoid)
            .unwrap();
        let worker = threads.try_recv().unwrap();
        assert_ne!(worker, thread::current().id());
        worker
    })
}

#[test]
fn by_class_runs_both_devices_on_the_same_worker() {
    let [first, second, first_again] = callback_threads(SerialModel::ByClass);
    assert_eq!(first, second);
    assert_eq!(first, first_again);
}

#[test]
fn by_device_runs_each_device_on_its_own_worker() {
    let [first, second, first_again] = callback_threads(SerialModel::ByDevice);
    assert_ne!(first, second);
    assert_eq!(first, first_again);
}

#[test]
fn command_input_that_conflicts_with_metadata_never_reaches_the_handler() {
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            counter_class(),
            vec![DeviceRegistration::new(FIRST, FIRST_KEY, Counter(0))],
        )
        .unwrap();
    let device = runtime.registry().by_name(FIRST).unwrap();

    assert_eq!(
        device.command_signature("Increment").unwrap(),
        Some(CommandSignature::VOID_TO_LONG_ARRAY)
    );
    let error = device
        .command_inout("Increment", TangoAny::DevLong(42))
        .unwrap_err();
    assert_eq!(error.errors[0].reason, "API_IncompatibleCmdArgumentType");
    assert_eq!(count(&device), AttrValUnion::ATT_LONG(vec![0]));
    assert_eq!(increment(&device), TangoAny::DevVarLongArray(vec![1]));
}

#[test]
fn command_permission_uses_current_state_and_callback_errors_are_preserved() {
    let class = counter_class().command(
        "Guarded",
        CommandSpec::new(|device: &mut Counter, _| {
            device.0 += 1;
            Err(fixture_error("Test_CommandFailed"))
        })
        .with_is_allowed(|device| device.0 > 0),
    );
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            class,
            vec![DeviceRegistration::new(FIRST, FIRST_KEY, Counter(0))],
        )
        .unwrap();
    let device = runtime.registry().by_name(FIRST).unwrap();

    let guarded = || {
        device
            .command_inout("Guarded", TangoAny::DevVoid)
            .unwrap_err()
    };
    assert_eq!(guarded().errors[0].reason, "API_CommandNotAllowed");
    assert_eq!(count(&device), AttrValUnion::ATT_LONG(vec![0]));
    assert_eq!(increment(&device), TangoAny::DevVarLongArray(vec![1]));
    assert_eq!(guarded(), fixture_error("Test_CommandFailed"));
}
