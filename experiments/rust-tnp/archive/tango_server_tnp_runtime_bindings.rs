#![cfg(feature = "tnp")]

use std::time::Duration;

use tango_client::DeviceProxy;
use tango_server::attribute::LongAttribute;
use tango_server::blocking;
use tango_server::device::DeviceImpl;
use tango_server::device_class::{CommandSignature, CommandSpec, DeviceClassSpec};
use tango_server::registry::{DeviceRegistration, DeviceRuntime};
use tango_server::tnp::Session;
use tango_tnp::{ClientEvent, ClientSession, Fault, Operation, Reply};
use tango_types::canonical::Attribute;
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, TangoAny, TimeVal,
};
use tokio::net::TcpListener;
use tokio::time::timeout;

const DEVICE: &str = "test/counter/1";
const OBJECT_KEY: &str = "counter-key";
const SERVER: &str = "counter/1";
const SEED: i32 = -42;
const DEADLINE: Duration = Duration::from_secs(5);

struct Counter(i32);

impl DeviceImpl for Counter {}

#[tokio::test]
async fn iiop_and_tnp_share_registered_counter_state() {
    let class = DeviceClassSpec::new()
        .scalar_long_attribute(
            "count",
            LongAttribute::new(|d: &mut Counter| Ok(d.0.into())).with_write(|d, count| {
                d.0 = count;
                Ok(())
            }),
        )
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
        .command(
            "ResetCount",
            // Void input can reach the callback; only the scalar DevLong output
            // is unsupported by TNP, so rejecting after execution is too late.
            CommandSpec::new(|d: &mut Counter, _| {
                d.0 = 0;
                Ok(TangoAny::DevLong(d.0))
            })
            .with_signature(CommandSignature {
                in_type: 0,
                out_type: 3,
            }),
        );
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            class,
            vec![DeviceRegistration::new(
                DEVICE,
                OBJECT_KEY.as_bytes(),
                Counter(0),
            )],
        )
        .unwrap();
    let registry = runtime.registry();
    let device = registry.by_name(DEVICE).unwrap();
    let mut server = Session::new(SERVER, registry.clone()).unwrap();
    let mut client = ClientSession::new(SERVER).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let proxy =
        DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:1.2@{addr}/{OBJECT_KEY}")).unwrap();

    let serve = async move {
        let (stream, _) = listener.accept().await.unwrap();
        let stream = stream.into_std().unwrap();
        stream.set_nonblocking(false).unwrap();
        // Bound blocking socket I/O even if the client path fails before teardown.
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        stream.set_write_timeout(Some(DEADLINE)).unwrap();
        tokio::task::spawn_blocking(move || blocking::serve_registered_conn(stream, &registry))
            .await
            .expect("IIOP server task panicked")
            .expect("IIOP server connection failed");
    };
    let exercise = async move {
        let seed = Attribute {
            name: "count".into(),
            value: AttrValUnion::ATT_LONG(vec![SEED]),
            quality: AttrQuality::ATTR_VALID,
            time: TimeVal {
                tv_sec: 0,
                tv_usec: 0,
                tv_nsec: 0,
            },
            r_dim: AttributeDim { dim_x: 0, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            err_list: Vec::new(),
            data_format: Some(AttrDataFormat::SCALAR),
            data_type: None,
        };
        proxy.write_attribute(&seed).await.expect("IIOP seed write");

        let hello = client.hello().unwrap();
        assert_eq!(
            client.receive(&server.handle(&hello)).unwrap(),
            ClientEvent::Welcome
        );
        let open = client.open(DEVICE).unwrap();
        assert_eq!(
            client.receive(&server.handle(&open)).unwrap(),
            ClientEvent::Opened
        );

        let mut command = |name: &str| {
            let frame = client.request(Operation::Command(name.into())).unwrap();
            client.receive(&server.handle(&frame)).unwrap()
        };
        assert_eq!(command("GetCount"), ClientEvent::Reply(Reply::Long(SEED)));
        assert_eq!(
            command("Increment"),
            ClientEvent::Reply(Reply::Long(SEED + 1))
        );
        assert_eq!(
            command("ResetCount"),
            ClientEvent::Fault(Fault::Unsupported)
        );

        let measured = device
            .read_attribute("count")
            .expect("low-level count read");
        assert_eq!(measured.value, AttrValUnion::ATT_LONG(vec![SEED + 1]));
        assert_eq!((measured.w_dim.dim_x, measured.w_dim.dim_y), (0, 0));

        let count = proxy
            .read_attribute("count")
            .await
            .expect("IIOP count read");
        assert!(count.err_list.is_empty(), "{count:?}");
        assert_eq!(count.quality, AttrQuality::ATTR_VALID);
        assert_eq!((count.r_dim.dim_x, count.r_dim.dim_y), (1, 0));
        assert_eq!((count.w_dim.dim_x, count.w_dim.dim_y), (1, 0));
        assert_eq!(
            count.value,
            AttrValUnion::ATT_LONG(vec![SEED + 1, SEED]),
            "the TNP increment should change the measurement, not the setpoint; the rejected reset must not run"
        );
        drop(proxy);
    };

    timeout(DEADLINE, async { tokio::join!(serve, exercise) })
        .await
        .expect("binding round trip or IIOP shutdown timed out");
    runtime.shutdown().unwrap();
}
