//! docs/16 §A "Properties" (device-level) — thin forwarding to
//! [`crate::db::Database`]'s already-built device-property vocabulary
//! (docs/18 C3 follow-up). No new wire logic here: this only resolves the
//! Database (`TANGO_HOST`, exactly like [`DeviceProxy::new`]'s name
//! resolution) and this device's own name, then delegates.

use crate::db::{Database, DbError, DbProperties};
use crate::device_proxy::{DeviceProxy, InvokeError, NewError};
use crate::tango_host::{self, TangoHostError};

/// The combined failure mode for a device-property op: this device's own
/// name lookup, the Database's `TANGO_HOST` resolution, building the
/// `Database` proxy itself, or the `Database` call can each fail
/// independently.
#[derive(Debug, Clone)]
pub enum PropertyError {
    Invoke(InvokeError),
    TangoHost(TangoHostError),
    Database(NewError),
    Db(DbError),
}

impl From<InvokeError> for PropertyError {
    fn from(e: InvokeError) -> Self {
        PropertyError::Invoke(e)
    }
}

impl From<TangoHostError> for PropertyError {
    fn from(e: TangoHostError) -> Self {
        PropertyError::TangoHost(e)
    }
}

impl From<NewError> for PropertyError {
    fn from(e: NewError) -> Self {
        PropertyError::Database(e)
    }
}

impl From<DbError> for PropertyError {
    fn from(e: DbError) -> Self {
        PropertyError::Db(e)
    }
}

impl DeviceProxy {
    /// `DbGetDeviceProperty` for this device.
    pub async fn get_property(&self, names: &[&str]) -> Result<DbProperties, PropertyError> {
        let db = self.database().await?;
        let name = self.cached_name().await?;
        Ok(db.get_device_property(&name, names).await?.properties)
    }

    /// `DbPutDeviceProperty` for this device.
    pub async fn put_property(&self, properties: &DbProperties) -> Result<(), PropertyError> {
        let db = self.database().await?;
        let name = self.cached_name().await?;
        db.put_device_property(&name, properties).await?;
        Ok(())
    }

    /// `DbDeleteDeviceProperty` for this device.
    pub async fn delete_property(&self, names: &[&str]) -> Result<(), PropertyError> {
        let db = self.database().await?;
        let name = self.cached_name().await?;
        db.delete_device_property(&name, names).await?;
        Ok(())
    }

    /// The Database this device is registered in, resolved through
    /// `TANGO_HOST` exactly like [`DeviceProxy::new`]'s name-resolution path
    /// — the same discovery, not a second mechanism.
    async fn database(&self) -> Result<Database, PropertyError> {
        let (host, port) = tango_host::tango_host()?;
        Ok(Database::from_corbaloc(&host, port)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop::{self, Version};
    use tango_types::generated::TangoAny;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn read_full_message(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Vec<u8> {
        let mut chunk = [0u8; 4096];
        loop {
            if buf.len() >= giop::MSG_HEADER_SIZE {
                let header = giop::parse_message_header(buf).expect("valid header");
                let total = giop::MSG_HEADER_SIZE + header.size as usize;
                if buf.len() >= total {
                    return buf.drain(..total).collect();
                }
            }
            let n = stream.read(&mut chunk).await.expect("read");
            assert!(n > 0, "peer closed before sending a full message");
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn reply_string(request_id: u32, s: &str) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| s.to_string().cdr_encode(w),
        )
    }

    fn reply_any(request_id: u32, value: &TangoAny) -> Vec<u8> {
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| value.cdr_encode(w),
        )
    }

    /// Guards a `TANGO_HOST` override for the duration of one test, same
    /// save/restore discipline as `device_proxy.rs`'s
    /// `dispatches_a_bare_name_by_resolving_through_the_database` — no other
    /// test in this crate reads or writes `TANGO_HOST`, so this does not race.
    struct TangoHostGuard(Option<String>);
    impl TangoHostGuard {
        fn set(value: &str) -> Self {
            let previous = std::env::var("TANGO_HOST").ok();
            // SAFETY: restored on drop before any other test can observe it.
            unsafe { std::env::set_var("TANGO_HOST", value) };
            TangoHostGuard(previous)
        }
    }
    impl Drop for TangoHostGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
                None => unsafe { std::env::remove_var("TANGO_HOST") },
            }
        }
    }

    #[tokio::test]
    async fn get_property_resolves_the_database_through_tango_host_and_this_devices_name() {
        let db_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let db_port = db_listener.local_addr().unwrap().port();
        let db_task = tokio::spawn(async move {
            let (mut stream, _) = db_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "command_inout_4");
            let mut r = req.body_reader(&frame);
            let command = String::cdr_decode(&mut r).unwrap();
            assert_eq!(command, "DbGetDeviceProperty");
            let argin = TangoAny::cdr_decode(&mut r).unwrap();
            assert_eq!(
                argin,
                TangoAny::DevVarStringArray(vec![
                    "sys/tg_test/1".to_string(),
                    "polled_attr".to_string(),
                ])
            );
            let reply = TangoAny::DevVarStringArray(vec![
                "sys/tg_test/1".to_string(),
                "1".to_string(),
                "polled_attr".to_string(),
                "1".to_string(),
                "1000".to_string(),
            ]);
            stream
                .write_all(&reply_any(req.request_id, &reply))
                .await
                .unwrap();
        });

        let dev_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dev_port = dev_listener.local_addr().unwrap().port();
        let dev_task = tokio::spawn(async move {
            let (mut stream, _) = dev_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let frame = read_full_message(&mut stream, &mut buf).await;
            let req = giop::parse_request(&frame).unwrap();
            assert_eq!(req.operation, "_get_name");
            stream
                .write_all(&reply_string(req.request_id, "sys/tg_test/1"))
                .await
                .unwrap();
        });

        let _guard = TangoHostGuard::set(&format!("127.0.0.1:{db_port}"));
        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{dev_port}/dev/a/1"))
                .unwrap();
        let props = dev
            .get_property(&["polled_attr"])
            .await
            .expect("get_property");

        dev_task.await.unwrap();
        db_task.await.unwrap();
        assert_eq!(props.get("polled_attr"), Some(&vec!["1000".to_string()]));
    }
}
