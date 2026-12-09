//! Device-server runtime: the process that owns listening sockets, device
//! instances, class-level command/attribute/pipe registration, polling,
//! event publication, locking, and the admin device. See docs/20 in the
//! parent repo for the design this crate builds toward.
#[cfg(feature = "macros")]
extern crate self as tango_server;
/// Annotate an inherent impl and generate its `DeviceClassSpec`.
///
/// ```
/// struct Counter(i32);
///
/// #[tango_server::device]
/// impl Counter {
///     #[attribute]
///     fn count(&self) -> i32 { self.0 }
///
///     #[command]
///     fn reset(&mut self) { self.0 = 0; }
/// }
///
/// let _class = Counter::class();
/// ```
///
/// A setter must take the same type as its getter returns:
///
/// ```compile_fail,E0308
/// struct Counter(i32);
/// #[tango_server::device]
/// impl Counter {
///     #[attribute(write = set_count)]
///     fn count(&self) -> i32 { self.0 }
///     fn set_count(&mut self, value: f64) { self.0 = value as i32; }
/// }
/// ```
#[cfg(feature = "macros")]
pub use tango_server_macros::device;
pub use tango_types::generated::DevFailed;

pub mod acceptor;
#[cfg(feature = "runner")]
mod admin;
pub mod attribute;
pub mod blocking;
#[cfg(feature = "runner")]
mod database_config;
pub mod device;
pub mod device_class;
pub mod dispatch;
mod giop_dispatch;
#[cfg(feature = "giop-quic")]
mod giop_quic;
pub mod idl;
mod locking;
#[cfg(feature = "events")]
mod polling;
#[cfg(feature = "events")]
pub use polling::{ChangeEvent, ChangePublisher, EventPublisher};
#[cfg(feature = "runner")]
mod publication;
#[cfg(feature = "giop-quic")]
pub mod quic;
pub mod registry;
#[cfg(feature = "runner")]
pub mod runner;
#[cfg(feature = "runner")]
mod runner_iiop;
#[cfg(feature = "runner")]
pub use runner::{ServerBuilder, ServerConfig, ServerError};

/// Generate `main` for a single device with `Default` and a `class()` method.
/// The runner still owns deployment options such as the Database and listeners.
#[cfg(feature = "runner")]
#[macro_export]
macro_rules! run_server {
    (server = $server:literal, $name:literal => $device:ty $(,)?) => {
        fn main() -> ::core::result::Result<(), $crate::ServerError> {
            $crate::ServerBuilder::new($server)
                .device(
                    $name,
                    <$device>::class(),
                    <$device as ::core::default::Default>::default(),
                )
                .run()
        }
    };
}
