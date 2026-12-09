use tango_server::idl::server::{Device, Device_2, Device_3, Device_4, Device_5, Device_6};
use tango_types::generated::{DevFailed, DevState};

struct HelloDevice;

impl Device for HelloDevice {
    fn _get_name(&mut self) -> Result<String, DevFailed> {
        Ok("test/tango-server/1".to_string())
    }

    fn _get_state(&mut self) -> Result<DevState, DevFailed> {
        Ok(DevState::ON)
    }

    fn _get_status(&mut self) -> Result<String, DevFailed> {
        Ok("The device is in the ON state.".to_string())
    }

    fn ping(&mut self) -> Result<(), DevFailed> {
        Ok(())
    }
}

impl Device_2 for HelloDevice {}
impl Device_3 for HelloDevice {}
impl Device_4 for HelloDevice {}
impl Device_5 for HelloDevice {}
impl Device_6 for HelloDevice {}

#[tokio::test]
async fn ping_state_status_name_round_trip() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        tango_server::blocking::serve(listener, || HelloDevice).unwrap();
    });

    let corbaloc = format!("corbaloc:iiop:127.0.0.1:{port}/test/tango-server/1");
    let dev = tango_client::DeviceProxy::from_corbaloc_str(&corbaloc).unwrap();

    assert!(dev.ping().await.is_ok());
    assert_eq!(dev.name().await.unwrap(), "test/tango-server/1");
    assert_eq!(dev.state().await.unwrap(), DevState::ON);
    assert_eq!(
        dev.status().await.unwrap(),
        "The device is in the ON state."
    );
}
