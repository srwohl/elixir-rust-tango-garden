#![cfg(feature = "runner")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tango_client::DeviceProxy;
use tango_server::attribute::LongAttribute;
use tango_server::device::DeviceImpl;
use tango_server::device_class::DeviceClassSpec;
use tango_server::{ServerBuilder, ServerConfig, ServerError};
use tango_types::generated::{AttrValUnion, DevFailed};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);
type Events = Arc<Mutex<Vec<(&'static str, i32)>>>;

struct Counter(i32, Events);

impl DeviceImpl for Counter {
    fn init_device(&mut self) -> Result<(), DevFailed> {
        self.1.lock().unwrap().push(("init", self.0));
        Ok(())
    }

    fn delete_device(&mut self) -> Result<(), DevFailed> {
        self.1.lock().unwrap().push(("delete", self.0));
        Ok(())
    }
}

fn class() -> DeviceClassSpec<Counter> {
    // Explicit, data-driven registration uses the same class table as a fixed definition.
    ["count", "another_count"]
        .into_iter()
        .fold(DeviceClassSpec::new(), |class, name| {
            class.scalar_long_attribute(name, LongAttribute::from_value(|d: &mut Counter| d.0))
        })
}

#[tokio::test]
async fn runner_hosts_class_instances_and_closes_sockets_before_cleanup() {
    let events = Events::default();
    let server = ServerBuilder::new("counter/1")
        .class(
            class(),
            [
                ("test/counter/first", Counter(1, events.clone())),
                ("test/counter/second", Counter(2, events.clone())),
            ],
        )
        .bind(ServerConfig::default())
        .await
        .unwrap();
    let endpoints = server.endpoints();
    assert_eq!(endpoints.iiop.ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(endpoints.iiop.port(), 0);
    assert_eq!(endpoints.quic, None);
    assert_eq!(*events.lock().unwrap(), [("init", 1), ("init", 2)]);

    let (stop, shutdown) = oneshot::channel();
    let server = tokio::spawn(server.serve_until(async {
        let _ = shutdown.await;
    }));
    let exercise = async {
        for (name, value) in [("test/counter/first", 1), ("test/counter/second", 2)] {
            let proxy = DeviceProxy::from_corbaloc_str(&format!(
                "corbaloc:iiop:1.2@{}/{name}",
                endpoints.iiop
            ))
            .unwrap();
            proxy.ping().await.unwrap();
            assert_eq!(
                proxy.read_attribute("another_count").await.unwrap().value,
                AttrValUnion::ATT_LONG(vec![value])
            );
        }
        let mut idle = TcpStream::connect(endpoints.iiop).await.unwrap();
        stop.send(()).unwrap();
        let result = idle.read(&mut [0]).await;
        assert!(
            matches!(result, Ok(0) | Err(_)),
            "unexpected bytes after shutdown: {result:?}"
        );
        server.await.unwrap().unwrap();
    };
    timeout(WAIT, exercise)
        .await
        .expect("runner failed to serve or shut down");
    assert_eq!(
        *events.lock().unwrap(),
        [("init", 1), ("init", 2), ("delete", 2), ("delete", 1)]
    );
}

#[tokio::test]
async fn listener_configuration_errors_do_not_start_devices() {
    let events = Events::default();
    let builder = || {
        ServerBuilder::new("counter/1").device(
            "test/counter/first",
            class(),
            Counter(1, events.clone()),
        )
    };
    let nonlocal = ServerConfig {
        iiop_addr: "0.0.0.0:0".parse().unwrap(),
        ..ServerConfig::default()
    };
    assert!(matches!(
        builder().bind(nonlocal).await,
        Err(ServerError::Configuration(_))
    ));

    let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = ServerConfig {
        iiop_addr: occupied.local_addr().unwrap(),
        ..ServerConfig::default()
    };
    assert!(
        matches!(builder().bind(config).await, Err(ServerError::Io(err)) if err.kind() == std::io::ErrorKind::AddrInUse)
    );
    assert!(events.lock().unwrap().is_empty());
}
