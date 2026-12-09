//! Application-level launcher for the loopback pilot.

use std::collections::HashMap;
use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use tango_types::generated::DevFailed;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::task::{spawn_blocking, JoinError};

use crate::device::{DeviceConfiguration, DeviceImpl};
use crate::device_class::DeviceClassSpec;
use crate::registry::{DeviceRegistration, DeviceRegistry, DeviceRuntime};
use crate::runner_iiop;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("{0}")]
    Configuration(String),
    #[error("server I/O: {0}")]
    Io(#[from] io::Error),
    #[error("device runtime failed: {0:?}")]
    Device(DevFailed),
    #[error("server task failed: {0}")]
    Task(#[from] JoinError),
    #[error("Tango Database: {0}")]
    Database(String),
}

/// Deployment settings for the loopback runner, independent of device classes.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub iiop_addr: SocketAddr,
    pub quic: Option<QuicConfig>,
    /// Opt in to a non-loopback GIOP/QUIC listener and advertise this address. Port 0 uses the bound port.
    pub quic_advertise_addr: Option<SocketAddr>,
    /// Explicit loopback Database address. `None` runs without registration.
    pub database_addr: Option<SocketAddr>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            iiop_addr: (Ipv4Addr::LOCALHOST, 0).into(),
            quic: None,
            quic_advertise_addr: None,
            database_addr: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct QuicConfig {
    pub addr: SocketAddr,
    pub tls_cert: PathBuf,
    pub tls_key: PathBuf,
}

/// The addresses actually bound, including the OS-selected port when set to zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    pub iiop: SocketAddr,
    pub quic: Option<SocketAddr>,
}

pub(crate) type DeviceConfigurations = HashMap<String, DeviceConfiguration>;
type Register =
    Box<dyn FnOnce(&mut DeviceRuntime, &mut DeviceConfigurations) -> Result<(), DevFailed> + Send>;

struct Registration {
    register: Register,
    configuration: crate::database_config::ConfigurationRequest,
}

/// Compose authored class specs with instance names. Deployment settings
/// are read by `run`, or supplied separately to `bind`.
pub struct ServerBuilder {
    server_id: String,
    registrations: Vec<Registration>,
}

impl ServerBuilder {
    pub fn new(server_id: impl Into<String>) -> Self {
        Self {
            server_id: server_id.into(),
            registrations: Vec::new(),
        }
    }

    pub fn device<D: DeviceImpl + 'static>(
        self,
        name: impl Into<String>,
        class: DeviceClassSpec<D>,
        device: D,
    ) -> Self {
        self.class(class, [(name, device)])
    }

    /// Register all instances of a class together, including those that share
    /// one worker under `SerialModel::ByClass`.
    pub fn class<D: DeviceImpl + 'static, N: Into<String>>(
        self,
        class: DeviceClassSpec<D>,
        instances: impl IntoIterator<Item = (N, D)>,
    ) -> Self {
        self.class_with_registrations(
            class,
            instances.into_iter().map(|(name, device)| {
                let name = name.into();
                // Direct clients need a predictable key. Database clients
                // use the opaque key from their published endpoint.
                let key = name.as_bytes().to_vec();
                DeviceRegistration::new(name, key, device)
            }),
        )
    }

    /// Low-level registration for services with a fixed wire object key, such
    /// as the Tango Database. Ordinary devices should use [`Self::class`].
    pub fn class_with_registrations<D: DeviceImpl + 'static>(
        mut self,
        class: DeviceClassSpec<D>,
        registrations: impl IntoIterator<Item = DeviceRegistration<D>>,
    ) -> Self {
        let devices: Vec<_> = registrations.into_iter().collect();
        if !devices.is_empty() {
            let configuration = crate::database_config::ConfigurationRequest {
                devices: devices
                    .iter()
                    .map(|device| device.name().to_owned())
                    .collect(),
                properties: class.property_defaults.keys().cloned().collect(),
                attributes: class.attributes.keys().cloned().collect(),
                memorized: class
                    .attributes
                    .iter()
                    .filter(|(_, attr)| attr.memorization().is_some())
                    .map(|(name, _)| name.clone())
                    .collect(),
            };
            self.registrations.push(Registration {
                register: Box::new(move |runtime, configurations| {
                    let mut devices = devices;
                    for device in &mut devices {
                        if let Some(config) = configurations.remove(device.name()) {
                            device.configure(config);
                        }
                    }
                    runtime.register_class(class, devices)
                }),
                configuration,
            });
        }
        self
    }

    /// Launch from a normal synchronous `main`. Deployment flags are handled
    /// here, not in the device implementation. Use `bind` inside an async app.
    pub fn run(self) -> Result<(), ServerError> {
        let Some(config) = parse_args(std::env::args_os().skip(1))? else {
            println!("{USAGE}");
            return Ok(());
        };
        self.run_with(config)
    }

    /// Launch until Ctrl-C, using explicit deployment settings instead of CLI flags.
    pub fn run_with(self, config: ServerConfig) -> Result<(), ServerError> {
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(config_error(
                "use ServerBuilder::bind from an async application",
            ));
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let shutdown = shutdown_signal()?;
                let server = self.bind(config).await?;
                server
                    .serve(shutdown, std::future::pending(), print_ready)
                    .await
            })
    }

    /// Initialize devices and bind listeners on the current Tokio runtime.
    /// Nothing serves requests or publishes Database exports until
    /// `BoundServer::serve_until` is polled.
    pub async fn bind(self, config: ServerConfig) -> Result<BoundServer, ServerError> {
        if self.server_id.is_empty() || self.server_id.contains('\0') {
            return Err(config_error(
                "server identity must be nonempty and contain no NUL",
            ));
        }
        if self.registrations.is_empty() {
            return Err(config_error(
                "register at least one device before launching",
            ));
        }
        check_loopback("IIOP", config.iiop_addr)?;
        let advertised_quic = config.quic_advertise_addr;
        if advertised_quic.is_some() && config.quic.is_none() {
            return Err(config_error(
                "--quic-advertise requires a GIOP/QUIC listener",
            ));
        }

        let database = config.database_addr.map(|addr| {
            check_loopback("Database", addr)?;
            if addr.port() == 0 {
                return Err(config_error("Database port must be nonzero"));
            }
            let valid_id = self.server_id.split_once('/').is_some_and(|(server, instance)| {
                !server.is_empty() && !instance.is_empty() && !instance.contains('/')
            }) && !self.server_id.chars().any(char::is_whitespace);
            if !valid_id {
                return Err(config_error("Database publication requires a server identity of the form executable/instance"));
            }
            Ok((addr, self.server_id.clone()))
        }).transpose()?;
        let admin_name = database
            .as_ref()
            .map(|(_, server)| format!("dserver/{}", server.to_ascii_lowercase()));
        let admin_to_register = admin_name.clone();
        #[cfg(not(feature = "giop-quic"))]
        if config.quic.is_some() {
            return Err(config_error(
                "enable the tango-server `giop-quic` feature to start a QUIC listener",
            ));
        }
        #[cfg(feature = "giop-quic")]
        let quic_identity = config
            .quic
            .map(|quic| QuicIdentity::load(quic, advertised_quic))
            .transpose()?;

        let mut instance_configuration = if let Some((addr, server)) = &database {
            crate::database_config::load(
                *addr,
                server,
                self.registrations.iter().map(|entry| &entry.configuration),
            )
            .await?
        } else {
            Default::default()
        };

        let iiop = TcpListener::bind(config.iiop_addr).await?;
        let iiop_addr = iiop.local_addr()?;
        #[cfg(feature = "events")]
        let events = if let Some((addr, server)) = &database {
            Some(crate::polling::Events::bind(&addr.to_string(), server).await?)
        } else {
            None
        };
        #[cfg(feature = "events")]
        let subscriptions = events.as_ref().map(crate::polling::Events::subscriptions);
        #[cfg(feature = "events")]
        if let Some(events) = &events {
            for registration in &self.registrations {
                for name in &registration.configuration.devices {
                    instance_configuration
                        .entry(name.clone())
                        .or_default()
                        .events = Some(events.publisher());
                }
            }
        }
        let runtime = spawn_blocking(move || {
            let mut runtime = DeviceRuntime::new();
            for registration in self.registrations {
                (registration.register)(&mut runtime, &mut instance_configuration)?;
            }
            if let Some(name) = admin_to_register {
                crate::admin::register(
                    &mut runtime,
                    &name,
                    #[cfg(feature = "events")]
                    subscriptions,
                )?;
            }
            Ok(runtime)
        })
        .await?
        .map_err(ServerError::Device)?;
        let registry = runtime.registry();
        let registry = match admin_name {
            Some(name) => registry.with_admin_name(name),
            None => registry,
        };

        #[cfg(feature = "giop-quic")]
        let (quic, quic_addr) = if let Some(identity) = quic_identity {
            let bound = identity.bind(registry.clone()).and_then(|listener| {
                let addr = listener.local_addr()?;
                Ok((Some(listener), Some(addr)))
            });
            match bound {
                Ok(bound) => bound,
                Err(err) => {
                    let _ = stop_runtime(runtime).await;
                    return Err(err.into());
                }
            }
        } else {
            (None, None)
        };
        #[cfg(not(feature = "giop-quic"))]
        let quic_addr = None;

        Ok(BoundServer {
            runtime,
            registry,
            iiop,
            #[cfg(feature = "giop-quic")]
            quic,
            endpoints: Endpoints {
                iiop: iiop_addr,
                quic: quic_addr,
            },
            database,
            advertised_quic,
            #[cfg(feature = "events")]
            events,
        })
    }
}

pub struct BoundServer {
    runtime: DeviceRuntime,
    registry: DeviceRegistry,
    iiop: TcpListener,
    #[cfg(feature = "giop-quic")]
    quic: Option<crate::quic::Listener>,
    endpoints: Endpoints,
    database: Option<(SocketAddr, String)>,
    advertised_quic: Option<SocketAddr>,
    #[cfg(feature = "events")]
    events: Option<crate::polling::Events>,
}

impl BoundServer {
    pub fn endpoints(&self) -> Endpoints {
        self.endpoints
    }

    /// Set wire identity for a standalone service that has no upstream Database.
    /// A Database-backed runner obtains this metadata from publication instead.
    pub fn with_standalone_metadata(
        mut self,
        admin: String,
        info: HashMap<String, tango_types::generated::DevInfo>,
    ) -> Result<Self, ServerError> {
        if self.database.is_some() {
            return Err(config_error(
                "standalone metadata requires no upstream Database",
            ));
        }
        if std::iter::once(&admin)
            .chain(info.keys())
            .any(|name| self.registry.by_name(name).is_none())
        {
            return Err(config_error(
                "standalone metadata must name registered devices",
            ));
        }
        self.registry = self.registry.with_admin_name(admin).with_info(info);
        Ok(self)
    }

    /// Publish configured exports and serve requests. On shutdown or listener
    /// failure, close listeners, withdraw exports, and run device cleanup hooks.
    /// Drive this future to completion for orderly shutdown.
    pub async fn serve_until(self, shutdown: impl Future<Output = ()>) -> Result<(), ServerError> {
        self.serve(shutdown, std::future::pending(), |_| Ok(()))
            .await
    }

    /// Stop QUIC independently while leaving IIOP and the original Database
    /// offer in place. This models a stale offer in the fallback lab. Signal
    /// `shutdown` as usual to stop the server and withdraw the whole offer.
    #[cfg(feature = "giop-quic")]
    pub async fn serve_until_with_quic_shutdown(
        self,
        shutdown: impl Future<Output = ()>,
        quic_shutdown: impl Future<Output = ()>,
    ) -> Result<(), ServerError> {
        self.serve(shutdown, quic_shutdown, |_| Ok(())).await
    }

    async fn serve(
        self,
        shutdown: impl Future<Output = ()>,
        _quic_shutdown: impl Future<Output = ()>,
        on_ready: impl FnOnce(Endpoints) -> io::Result<()>,
    ) -> Result<(), ServerError> {
        let Self {
            runtime,
            registry,
            iiop,
            #[cfg(feature = "giop-quic")]
            quic,
            endpoints,
            database,
            advertised_quic,
            #[cfg(feature = "events")]
            events,
        } = self;
        let mut offered = endpoints;
        if let (Some(mut public), Some(bound)) = (advertised_quic, endpoints.quic) {
            if public.port() == 0 {
                public.set_port(bound.port());
            }
            offered.quic = Some(public);
        }
        let mut publication = if let Some((addr, server)) = database {
            match crate::publication::Publication::publish(addr, &server, &registry, offered).await
            {
                Ok(publication) => Some(publication),
                Err(err) => {
                    drop(iiop);
                    #[cfg(feature = "giop-quic")]
                    drop(quic);
                    let _ = stop_runtime(runtime).await;
                    return Err(err);
                }
            }
        } else {
            None
        };

        let registry = match &mut publication {
            Some(publication) => registry.with_info(publication.take_info()),
            None => registry,
        };

        let serving = async move {
            on_ready(endpoints)?;
            #[cfg(feature = "giop-quic")]
            if let Some(quic) = quic {
                let quic = quic.with_registry(registry.clone());
                return serve_both(iiop, registry, quic, shutdown, _quic_shutdown).await;
            }
            runner_iiop::serve(iiop, registry, shutdown)
                .await
                .map_err(ServerError::Io)
        };
        #[cfg(feature = "events")]
        let serving = async move {
            if let Some(events) = events {
                let (stop, stopped) = tokio::sync::oneshot::channel();
                let serving = async move {
                    let result = serving.await;
                    let _ = stop.send(());
                    result
                };
                let (result, ()) = tokio::join!(
                    serving,
                    events.run(async {
                        let _ = stopped.await;
                    })
                );
                result
            } else {
                serving.await
            }
        };
        let serving = serving.await;
        let serving = match publication {
            Some(publication) => serving.and(publication.withdraw().await),
            None => serving,
        };
        serving.and(stop_runtime(runtime).await)
    }
}

fn print_ready(endpoints: Endpoints) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    write!(stdout, "READY iiop={}", endpoints.iiop)?;
    if let Some(addr) = endpoints.quic {
        write!(stdout, " quic={addr}")?;
    }
    writeln!(stdout)?;
    stdout.flush()
}

async fn stop_runtime(runtime: DeviceRuntime) -> Result<(), ServerError> {
    spawn_blocking(move || runtime.shutdown())
        .await?
        .map_err(ServerError::Device)
}

fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    #[cfg(unix)]
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(windows)]
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        #[cfg(unix)]
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
        #[cfg(windows)]
        let _ = interrupt.recv().await;
    })
}

#[cfg(feature = "giop-quic")]
async fn serve_both(
    iiop: TcpListener,
    registry: DeviceRegistry,
    quic: crate::quic::Listener,
    shutdown: impl Future<Output = ()>,
    quic_shutdown: impl Future<Output = ()>,
) -> Result<(), ServerError> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::watch;
    async fn stop_requested(mut stopping: watch::Receiver<bool>) {
        let _ = stopping.wait_for(|&stop| stop).await;
    }
    let (stop, stopping) = watch::channel(false);
    let iiop = runner_iiop::serve(iiop, registry, stop_requested(stopping.clone()));
    let independent_stop = AtomicBool::new(false);
    let quic = quic.run(async {
        tokio::select! {
            () = stop_requested(stopping) => {},
            () = quic_shutdown => independent_stop.store(true, Ordering::Relaxed),
        }
    });
    tokio::pin!(iiop, quic, shutdown);
    let (iiop_result, quic_result) = tokio::select! {
        () = &mut shutdown => {
            stop.send_replace(true);
            tokio::join!(&mut iiop, &mut quic)
        }
        result = &mut iiop => {
            stop.send_replace(true);
            (result, quic.await)
        }
        result = &mut quic => {
            if result.is_ok() && independent_stop.load(Ordering::Relaxed) {
                let iiop_result = tokio::select! {
                    result = &mut iiop => result,
                    () = &mut shutdown => {
                        stop.send_replace(true);
                        iiop.await
                    }
                };
                (iiop_result, result)
            } else {
                stop.send_replace(true);
                (iiop.await, result)
            }
        }
    };
    iiop_result?;
    quic_result?;
    Ok(())
}

#[cfg(feature = "giop-quic")]
struct QuicIdentity {
    addr: SocketAddr,
    network: bool,
    chain: Vec<crate::quic::CertificateDer<'static>>,
    key: crate::quic::PrivateKeyDer<'static>,
}

#[cfg(feature = "giop-quic")]
impl QuicIdentity {
    fn load(config: QuicConfig, advertised: Option<SocketAddr>) -> Result<Self, ServerError> {
        use rustls_pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
        if let Some(advertised) = advertised {
            // Port zero is resolved only once the listener is bound.
            if tango_giop::quic::endpoint_scope(SocketAddr::new(advertised.ip(), 1)) != Ok("site")
                || !config.addr.is_ipv4()
                || config.addr.ip().is_loopback()
            {
                return Err(config_error("network GIOP/QUIC needs a non-loopback IPv4 bind and unicast advertised address"));
            }
        } else {
            check_loopback("QUIC", config.addr)?;
        }
        let chain = CertificateDer::pem_file_iter(&config.tls_cert)
            .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
            .map_err(|err| {
                config_error(format!(
                    "read TLS certificates from {:?}: {err}",
                    config.tls_cert
                ))
            })?;
        let key = PrivateKeyDer::from_pem_file(&config.tls_key).map_err(|err| {
            config_error(format!("read TLS key from {:?}: {err}", config.tls_key))
        })?;
        Ok(Self {
            addr: config.addr,
            network: advertised.is_some(),
            chain,
            key,
        })
    }

    fn bind(self, registry: DeviceRegistry) -> io::Result<crate::quic::Listener> {
        if self.network {
            crate::quic::Listener::bind_giop_network(self.addr, registry, self.chain, self.key)
        } else {
            crate::quic::Listener::bind_giop(self.addr, registry, self.chain, self.key)
        }
    }
}

const USAGE: &str =
    "Usage: SERVER [--iiop ADDR] [--quic ADDR --tls-cert PEM --tls-key PEM] [--database ADDR]\n\
    --iiop defaults to 127.0.0.1:0; --quic is optional and requires the `giop-quic` feature.\n\
    --quic-advertise ADDR enables the IPv4 network GIOP/QUIC profile (port 0 uses the bound port).\n\
    --database ADDR loads configuration and publishes pre-defined devices.";

fn parse_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<Option<ServerConfig>, ServerError> {
    let mut config = ServerConfig::default();
    let (mut quic, mut cert, mut key) = (None, None, None);
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| config_error(format!("missing value for {flag:?}; see --help")))
        };
        match flag.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--iiop") => config.iiop_addr = parse_addr("--iiop", value()?)?,
            Some("--database") => config.database_addr = Some(parse_addr("--database", value()?)?),
            Some("--quic") => quic = Some(parse_addr("--quic", value()?)?),
            Some("--quic-advertise") => {
                config.quic_advertise_addr = Some(parse_addr("--quic-advertise", value()?)?)
            }

            Some("--tls-cert") => cert = Some(value()?.into()),
            Some("--tls-key") => key = Some(value()?.into()),
            _ => {
                return Err(config_error(format!(
                    "unknown argument {flag:?}; see --help"
                )))
            }
        }
    }

    config.quic = match (quic, cert, key) {
        (None, None, None) => None,
        (Some(addr), Some(tls_cert), Some(tls_key)) => Some(QuicConfig {
            addr,
            tls_cert,
            tls_key,
        }),
        _ => {
            return Err(config_error(
                "--quic, --tls-cert, and --tls-key must be supplied together",
            ))
        }
    };
    Ok(Some(config))
}

fn parse_addr(flag: &str, value: OsString) -> Result<SocketAddr, ServerError> {
    value
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| config_error(format!("invalid socket address {value:?} for {flag}")))
}

fn check_loopback(label: &str, addr: SocketAddr) -> Result<(), ServerError> {
    if addr.ip() == Ipv4Addr::LOCALHOST {
        Ok(())
    } else {
        Err(config_error(format!(
            "{label} must bind to 127.0.0.1 in the loopback runner, got {addr}"
        )))
    }
}

fn config_error(message: impl Into<String>) -> ServerError {
    ServerError::Configuration(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<ServerConfig>, ServerError> {
        parse_args(args.iter().copied().map(OsString::from))
    }

    #[test]
    fn command_line_defaults_to_iiop_only_and_accepts_help() {
        let config = parse(&[]).unwrap().unwrap();
        assert_eq!(config.iiop_addr, (Ipv4Addr::LOCALHOST, 0).into());
        assert!(config.quic.is_none());
        assert!(config.database_addr.is_none());
        assert!(parse(&["--help"]).unwrap().is_none());
    }

    #[test]
    fn database_configuration_does_not_require_quic() {
        let config = parse(&["--database", "127.0.0.1:10000"]).unwrap().unwrap();
        assert_eq!(
            config.database_addr,
            Some((Ipv4Addr::LOCALHOST, 10000).into())
        );
        assert!(config.quic.is_none());
    }

    #[test]
    fn quic_configuration_requires_an_address_and_both_pem_paths() {
        assert!(matches!(
            parse(&["--quic", "127.0.0.1:0"]),
            Err(ServerError::Configuration(_))
        ));
        assert!(matches!(
            parse(&["--tls-key", "leaf.key"]),
            Err(ServerError::Configuration(_))
        ));
        let config = parse(&[
            "--quic",
            "127.0.0.1:0",
            "--tls-cert",
            "leaf.pem",
            "--tls-key",
            "leaf.key",
        ])
        .unwrap()
        .unwrap()
        .quic
        .unwrap();
        assert_eq!(config.addr, (Ipv4Addr::LOCALHOST, 0).into());
        assert_eq!(config.tls_cert, PathBuf::from("leaf.pem"));
        assert_eq!(config.tls_key, PathBuf::from("leaf.key"));
    }

    #[test]
    fn command_line_accepts_quic_advertising_with_tls() {
        let config = parse(&[
            "--quic",
            "0.0.0.0:0",
            "--quic-advertise",
            "192.168.1.1:0",
            "--tls-cert",
            "leaf.pem",
            "--tls-key",
            "leaf.key",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(config.quic.unwrap().addr, (Ipv4Addr::UNSPECIFIED, 0).into());
        assert_eq!(
            config.quic_advertise_addr,
            Some("192.168.1.1:0".parse().unwrap())
        );
    }

    #[test]
    fn command_line_rejects_the_removed_quic_protocol_flag() {
        assert!(matches!(
            parse(&["--quic-protocol", "giop"]),
            Err(ServerError::Configuration(message)) if message.contains("unknown argument")
        ));
    }
}
