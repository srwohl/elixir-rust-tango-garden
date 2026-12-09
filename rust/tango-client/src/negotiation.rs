//! Device transport selection through the Tango Database.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rustls_pki_types::pem::PemObject;
use tango_giop::connection::{ClientConnection, Reply};
use tango_giop::quic::{self, Endpoint, EndpointError, ALPN, SCHEME as QUIC_SCHEME};
use tango_quic::{CertificateDer, Client};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::{timeout, timeout_at, Instant};

use crate::connection::{ConnectionHandle, RequestBody};
use crate::device_proxy::check_reply_status;
use crate::{
    Database, DbDeviceEndpoints, DbError, DeviceProxy, InvokeError, NewError, SelectedTransport,
};

const DATABASE_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(3);

const IIOP_SCHEME: &str = "giop+iiop";

/// Which device transports to request and consider. This does not secure the
/// separate Database connection, which still uses IIOP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackPolicy {
    SecureOnly,
    /// Allow a loopback IOR if the Database does not implement negotiation,
    /// no QUIC candidate was offered, or every attempted QUIC connection timed
    /// out before it was established.
    AllowPlaintext,
}

/// Failure to discover, connect to, or confirm a negotiated device.
#[derive(Debug)]
pub enum NegotiationError {
    Database(DbError),
    DatabaseTimeout,
    NoUsableEndpoint,
    InvalidQuicEndpoint(EndpointError),
    /// A QUIC endpoint was offered but `TANGO_QUIC_CA` is not set.
    MissingQuicCa,
    InvalidQuicCa {
        path: PathBuf,
        error: String,
    },
    QuicConnect(tango_quic::Error),
    InvalidIor(NewError),
    UnsupportedIiopProfile {
        host: String,
        port: u16,
        version: (u8, u8),
    },
    IiopConnect(io::Error),
    IdentityTimeout(SelectedTransport),
    IdentityRpc {
        transport: SelectedTransport,
        error: InvokeError,
    },
    InvalidIdentityReply(SelectedTransport),
    IdentityMismatch {
        transport: SelectedTransport,
        expected: String,
        actual: String,
    },
}

impl DeviceProxy {
    /// Resolve `name` (possibly an alias) through `DbImportDeviceEndpoints`,
    /// then try the offered QUIC endpoints in Database order. Discovery, each
    /// connection attempt, and read-only `_get_name` confirmation have deadlines.
    /// Only `AllowPlaintext` and a definitive command-not-found reply permit a
    /// legacy lookup, which shares the original discovery deadline.
    ///
    /// The returned proxy uses the confirmed connection for all device RPCs.
    /// It does not reconnect, switch transports, or replay a failed call.
    pub async fn connect_negotiated(
        db: &Database,
        name: &str,
        roots: impl IntoIterator<Item = CertificateDer<'static>>,
        policy: FallbackPolicy,
    ) -> Result<(Self, SelectedTransport), NegotiationError> {
        // A loopback IOR from a remote broker identifies the broker-side
        // host, not this client. Never reinterpret it as a local device.
        let allow_local_iiop = policy == FallbackPolicy::AllowPlaintext && db.is_local();
        let deadline = Instant::now() + DATABASE_TIMEOUT;
        let Some(offers) = discover(db, name, allow_local_iiop, deadline).await? else {
            let (device, ior) = timeout_at(deadline, db.import_legacy_device(name))
                .await
                .map_err(|_| NegotiationError::DatabaseTimeout)?
                .map_err(NegotiationError::Database)?;
            return connect_iiop(&ior, device).await;
        };
        let failure = match try_quic(db, &offers, false, || async { Ok(roots) }).await? {
            QuicAttempt::Connected(proxy) => return Ok((proxy, SelectedTransport::GiopQuic)),
            QuicAttempt::NotOffered => NegotiationError::NoUsableEndpoint,
            QuicAttempt::TimedOut(error) => NegotiationError::QuicConnect(error),
        };
        if allow_local_iiop {
            if let Some(ior) = legacy_offer(&offers) {
                return connect_iiop(ior, offers.device.clone()).await;
            }
        }
        Err(failure)
    }
}

/// Selection for the ordinary name-based `DeviceProxy::new` API. Unlike
/// the explicit pilot policy, compatibility does not pin the fallback TCP
/// connection or retry via IIOP after an advertised QUIC path times out.
pub(crate) async fn connect_default(db: &Database, name: &str) -> Result<DeviceProxy, NewError> {
    let deadline = Instant::now() + DATABASE_TIMEOUT;
    if let Some(offers) = discover(db, name, true, deadline)
        .await
        .map_err(default_error)?
    {
        match try_quic(db, &offers, true, configured_roots)
            .await
            .map_err(default_error)?
        {
            QuicAttempt::Connected(proxy) => Ok(proxy),
            QuicAttempt::TimedOut(error) => {
                Err(default_error(NegotiationError::QuicConnect(error)))
            }
            QuicAttempt::NotOffered => {
                legacy_proxy(db, &offers.device, legacy_offer(&offers), deadline).await
            }
        }
    } else {
        legacy_proxy(db, name, None, deadline).await
    }
}

fn default_error(error: NegotiationError) -> NewError {
    match error {
        NegotiationError::Database(error) => NewError::Import(error),
        error => NewError::Negotiation(Arc::new(error)),
    }
}

async fn discover(
    db: &Database,
    name: &str,
    allow_iiop: bool,
    deadline: Instant,
) -> Result<Option<DbDeviceEndpoints>, NegotiationError> {
    let accepts: &[&str] = if allow_iiop {
        &[QUIC_SCHEME, IIOP_SCHEME]
    } else {
        &[QUIC_SCHEME]
    };
    match timeout_at(deadline, db.import_device_endpoints(name, accepts))
        .await
        .map_err(|_| NegotiationError::DatabaseTimeout)?
    {
        Ok(offers) if offers.exported => Ok(Some(offers)),
        Ok(offers) => Err(NegotiationError::Database(DbError::NotExported {
            name: offers.device,
        })),
        Err(error) if allow_iiop && error.is_command_not_found() => Ok(None),
        Err(error) => Err(NegotiationError::Database(error)),
    }
}

fn legacy_offer(offers: &DbDeviceEndpoints) -> Option<&str> {
    offers
        .endpoints
        .iter()
        .find(|uri| uri.starts_with("IOR:"))
        .map(String::as_str)
}

async fn legacy_proxy(
    db: &Database,
    name: &str,
    offered_ior: Option<&str>,
    deadline: Instant,
) -> Result<DeviceProxy, NewError> {
    let proxy = if let Some(ior) = offered_ior {
        DeviceProxy::from_named_ior(ior, name)?
    } else {
        let ior = timeout_at(deadline, db.import_device(name))
            .await
            .map_err(|_| default_error(NegotiationError::DatabaseTimeout))??;
        DeviceProxy::from_named_ior(&ior, name)?
    };
    // An IOR from a remote broker must not redirect us to our own loopback.
    if !db.is_local() && is_loopback_ior(&proxy.host) {
        return Err(default_error(NegotiationError::UnsupportedIiopProfile {
            host: proxy.host,
            port: proxy.port,
            version: proxy.version,
        }));
    }
    Ok(proxy)
}

fn is_loopback_ior(host: &str) -> bool {
    host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

async fn configured_roots() -> Result<Vec<CertificateDer<'static>>, NegotiationError> {
    let path = std::env::var_os("TANGO_QUIC_CA")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .ok_or(NegotiationError::MissingQuicCa)?;
    let invalid = |error| NegotiationError::InvalidQuicCa {
        path: path.clone(),
        error,
    };
    let pem = tokio::fs::read(&path)
        .await
        .map_err(|error| invalid(error.to_string()))?;
    let roots = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    if roots.is_empty() {
        return Err(invalid("no PEM certificates found".into()));
    }
    Ok(roots)
}

enum QuicAttempt {
    Connected(DeviceProxy),
    NotOffered,
    TimedOut(tango_quic::Error),
}

async fn try_quic<R, F>(
    db: &Database,
    offers: &DbDeviceEndpoints,
    reconnect: bool,
    roots: impl FnOnce() -> F,
) -> Result<QuicAttempt, NegotiationError>
where
    R: IntoIterator<Item = CertificateDer<'static>>,
    F: Future<Output = Result<R, NegotiationError>>,
{
    let local = db.is_local();
    let mut quic = offers.endpoints.iter().filter_map(|uri| {
        let scheme = uri
            .split_once(':')
            .map_or(uri.as_str(), |(scheme, _)| scheme);
        if !scheme.eq_ignore_ascii_case(QUIC_SCHEME) {
            return None;
        }
        match Endpoint::parse(uri) {
            Ok(endpoint) if !local && endpoint.addr.ip().is_loopback() => None,
            result => Some(result.map_err(NegotiationError::InvalidQuicEndpoint)),
        }
    });
    let Some(first) = quic.next() else {
        return Ok(QuicAttempt::NotOffered);
    };
    let first = first?;
    let client =
        Client::new_network(ALPN, roots().await?).map_err(NegotiationError::QuicConnect)?;
    let mut last_timeout = None;
    for endpoint in std::iter::once(Ok(first)).chain(quic) {
        let endpoint = endpoint?;
        match client
            .connect(endpoint.addr, Instant::now() + CONNECT_TIMEOUT)
            .await
        {
            Ok(stream) => {
                let proxy = DeviceProxy::from_quic_stream(
                    endpoint.addr,
                    endpoint.object_key.clone(),
                    stream,
                );
                let (mut proxy, _) =
                    confirm_identity(proxy, offers.device.clone(), SelectedTransport::GiopQuic)
                        .await?;
                if reconnect {
                    proxy.allow_quic_reconnect(client, endpoint, offers.device.clone());
                }
                return Ok(QuicAttempt::Connected(proxy));
            }
            Err(error) if error.is_connect_timeout() => last_timeout = Some(error),
            Err(error) => return Err(NegotiationError::QuicConnect(error)),
        }
    }
    Ok(last_timeout.map_or(QuicAttempt::NotOffered, QuicAttempt::TimedOut))
}

/// The QUIC endpoint and trust configuration stay fixed after selection.
/// Only the connection actor may change, before a new operation is sent.
pub(crate) struct QuicConnection {
    client: Client,
    endpoint: Endpoint,
    name: String,
    cached: Mutex<Option<ConnectionHandle>>,
}

impl fmt::Debug for QuicConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicConnection")
            .field("addr", &self.endpoint.addr)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl QuicConnection {
    pub(crate) fn new(
        client: Client,
        endpoint: Endpoint,
        name: String,
        handle: ConnectionHandle,
    ) -> Self {
        Self {
            client,
            endpoint,
            name,
            cached: Mutex::new(Some(handle)),
        }
    }

    pub(crate) async fn handle(&self) -> Result<ConnectionHandle, NegotiationError> {
        let mut cached = self.cached.lock().await;
        if let Some(handle) = cached.as_ref().filter(|handle| handle.is_alive()) {
            return Ok(handle.clone());
        }
        let stream = self
            .client
            .connect(self.endpoint.addr, Instant::now() + CONNECT_TIMEOUT)
            .await
            .map_err(NegotiationError::QuicConnect)?;
        let handle = ConnectionHandle::from_stream(stream, quic::client_connection());
        confirm_name(&self.name, SelectedTransport::GiopQuic, async {
            let reply = handle
                .invoke_request(
                    &self.endpoint.object_key,
                    "_get_name",
                    RequestBody::Encoded(Vec::new()),
                )
                .await
                .map_err(InvokeError::Connection)?;
            check_reply_status(reply)
        })
        .await?;
        *cached = Some(handle.clone());
        Ok(handle)
    }

    pub(crate) async fn discard(&self, failed: &ConnectionHandle) {
        let mut cached = self.cached.lock().await;
        if cached
            .as_ref()
            .is_some_and(|handle| handle.same_actor(failed))
        {
            cached.take();
        }
    }
}

async fn connect_iiop(
    ior: &str,
    expected: String,
) -> Result<(DeviceProxy, SelectedTransport), NegotiationError> {
    let mut proxy = DeviceProxy::from_ior_str(ior).map_err(NegotiationError::InvalidIor)?;
    if !(proxy.host == "127.0.0.1" || proxy.host.eq_ignore_ascii_case("localhost"))
        || proxy.port == 0
        || !matches!(proxy.version, (1, 0..=2))
        || proxy.object_key.is_empty()
    {
        return Err(NegotiationError::UnsupportedIiopProfile {
            host: proxy.host,
            port: proxy.port,
            version: proxy.version,
        });
    }
    // Even an IOR spelling the host as `localhost` must never cause DNS or
    // dial an address other than the IPv4 loopback.
    let stream = timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port)),
    )
    .await
    .map_err(|error| NegotiationError::IiopConnect(io::Error::new(io::ErrorKind::TimedOut, error)))?
    .map_err(NegotiationError::IiopConnect)?;
    let version = tango_giop::giop::Version {
        major: proxy.version.0,
        minor: proxy.version.1,
    };
    proxy.pin_connection(ConnectionHandle::from_stream(
        stream,
        ClientConnection::new(version),
    ));
    confirm_identity(proxy, expected, SelectedTransport::Iiop).await
}

async fn confirm_identity(
    mut proxy: DeviceProxy,
    expected: String,
    transport: SelectedTransport,
) -> Result<(DeviceProxy, SelectedTransport), NegotiationError> {
    confirm_name(&expected, transport, proxy.invoke(1, "_get_name", &[])).await?;
    proxy.name = Some(expected);
    Ok((proxy, transport))
}

async fn confirm_name(
    expected: &str,
    transport: SelectedTransport,
    request: impl Future<Output = Result<Reply, InvokeError>>,
) -> Result<(), NegotiationError> {
    let reply = timeout(CONFIRM_TIMEOUT, request)
        .await
        .map_err(|_| NegotiationError::IdentityTimeout(transport))?
        .map_err(|error| NegotiationError::IdentityRpc { transport, error })?;
    let mut reader = reply.body_reader();
    let actual = reader
        .string()
        .map_err(|error| NegotiationError::IdentityRpc {
            transport,
            error: InvokeError::Decode(error),
        })?;
    if !reader.at_end() || reply.message.last() != Some(&0) {
        return Err(NegotiationError::InvalidIdentityReply(transport));
    }
    if actual != expected {
        return Err(NegotiationError::IdentityMismatch {
            transport,
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::{ByteOrder, Cdr};
    use tango_giop::giop;
    use tango_iiop::ior::Ior;
    use tango_types::generated::{DevVarLongStringArray, TangoAny};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const NAME: &str = "sys/test/1";

    async fn database() -> (TcpListener, Database) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let db =
            Database::from_corbaloc("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        (listener, db)
    }

    async fn reply_to(stream: &mut TcpStream, command: &str, value: TangoAny) {
        let mut frame = vec![0; giop::MSG_HEADER_SIZE];
        stream.read_exact(&mut frame).await.unwrap();
        let header = giop::parse_message_header(&frame).unwrap();
        frame.resize(giop::MSG_HEADER_SIZE + header.size as usize, 0);
        stream
            .read_exact(&mut frame[giop::MSG_HEADER_SIZE..])
            .await
            .unwrap();
        let request = giop::parse_request(&frame).unwrap();
        assert_eq!(request.body_reader(&frame).string().unwrap(), command);
        let reply = giop::encode_reply(
            giop::Version::V1_0,
            ByteOrder::Little,
            request.request_id,
            giop::NO_EXCEPTION,
            |writer| value.cdr_encode(writer),
        );
        stream.write_all(&reply).await.unwrap();
    }

    fn offers(exported: &str, endpoints: &[&str]) -> TangoAny {
        let mut lines = [
            "negotiation=1",
            "device=sys/test/1",
            "server=Test/1",
            "host=localhost",
            "pid=42",
            "class=Test",
            "version=5",
        ]
        .map(str::to_owned)
        .to_vec();
        lines.push(format!("exported={exported}"));
        lines.extend(endpoints.iter().map(|uri| format!("endpoint={uri}")));
        TangoAny::DevVarStringArray(lines)
    }

    #[tokio::test]
    async fn default_lookup_with_empty_offers_fetches_the_standard_ior() {
        let (listener, db) = database().await;
        let broker = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            reply_to(&mut stream, "DbImportDeviceEndpoints", offers("1", &[])).await;
            let ior = Ior::build(
                "IDL:Tango/Device_5:1.0",
                "127.0.0.1",
                12345,
                b"device".to_vec(),
            )
            .encode();
            reply_to(
                &mut stream,
                "DbImportDevice",
                TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                    lvalue: vec![1],
                    svalue: vec![NAME.into(), ior],
                }),
            )
            .await;
        });
        let proxy = connect_default(&db, NAME).await.unwrap();
        assert_eq!(proxy.transport(), SelectedTransport::Iiop);
        assert_eq!(proxy.endpoint(), ("127.0.0.1", 12345));
        assert_eq!(proxy.object_key, b"device");
        broker.await.unwrap();
    }

    #[tokio::test]
    async fn default_lookup_does_not_fall_back_for_unexported_devices_or_invalid_offers() {
        for (exported, endpoints) in [
            ("0", &[][..]),
            ("1", &["giop+quic://127.0.0.1:8080?scope=host&v=1"][..]),
        ] {
            let (listener, db) = database().await;
            let reply = offers(exported, endpoints);
            let broker = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                reply_to(&mut stream, "DbImportDeviceEndpoints", reply).await;
                assert!(
                    timeout(Duration::from_millis(100), stream.read(&mut [0]))
                        .await
                        .is_err(),
                    "unexpected legacy lookup after a rejected negotiation offer"
                );
            });
            let error = connect_default(&db, NAME).await.unwrap_err();
            if exported == "0" {
                assert!(matches!(
                    error,
                    NewError::Import(DbError::NotExported { .. })
                ));
            } else {
                assert!(
                    matches!(error, NewError::Negotiation(error) if matches!(&*error, NegotiationError::InvalidQuicEndpoint(_)))
                );
            }
            broker.await.unwrap();
        }
    }
}
