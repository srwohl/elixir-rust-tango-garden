//! `DeviceProxy` — the async client entry point, mirroring
//! `Tango.DeviceProxy.new/2` and normal Tango usage. This pass builds the
//! pure, unit-testable construction seam: address-form dispatch (`IOR:` /
//! `corbaloc:iiop:` / a device name), `TANGO_HOST` discovery, and the
//! IDL-version guard ops use to gate themselves. The op matrix
//! (`command_inout`, `read_attributes_5`, ...) and the actual `DbImportDevice`
//! name-resolution call are follow-ups — the latter needs the `DbDevImportInfo`
//! `Any` decode, not yet built (docs/17 T10 design notes).

use std::io;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use tokio::sync::{Mutex, OnceCell};

use tango_giop::giop;
use tango_iiop::connection::Reply;
use tango_iiop::ior::{self, IiopProfile, IorError};
use tango_types::generated::DevSource;

use crate::admin::{AdminDevice, AdminError};
use crate::connection::{self, ConnectionHandle};
use crate::db::{Database, DbError};
use crate::registry;
use crate::tango_host::{self, TangoHostError};

/// Every modern cppTango device is >= 5; matches `Tango.DeviceProxy`'s
/// `@default_idl_version`.
const DEFAULT_IDL_VERSION: u8 = 5;

/// A client handle to a Tango device. Construction is pure and synchronous
/// for the `IOR:`/`corbaloc:iiop:` forms; a device name additionally needs
/// the Database (`new` is `async fn` throughout for that reason, even where
/// today's scaffold never actually awaits).
#[derive(Debug, Clone)]
pub struct DeviceProxy {
    pub name: Option<String>,
    pub type_id: String,
    pub host: String,
    pub port: u16,
    pub version: (u8, u8),
    pub object_key: Vec<u8>,
    // `None` when the `type_id` names no Tango device interface (e.g. a bare
    // corbaloc with no IOR to read a version from); `idl_version()` applies
    // the "assume >= 5" fallback real Tango clients use.
    idl_version: Option<u8>,
    // This proxy's own claim on the shared per-endpoint connection actor
    // (docs/18 decision 7), held for as long as this `DeviceProxy` is —
    // matching cppTango's own model (a `DeviceProxy` keeps its connection
    // open for the object's lifetime, not just for one call). Populated
    // lazily on first use and reused by every later call *on this proxy*;
    // separate from the registry's own `Weak` sharing, which is what lets a
    // second proxy (or this one, after eviction) find the same actor.
    // `Arc`-wrapped so `Clone`ing a `DeviceProxy` shares one cache slot
    // rather than each clone re-resolving independently. See
    // `connection_handle` for why this must not be held across the network
    // round trip itself, only across the (cheap) cache check/populate.
    conn: Arc<Mutex<Option<ConnectionHandle>>>,
    // This device's admin device, resolved once and reused for this
    // proxy's whole lifetime — cppTango's own model exactly
    // (`DeviceProxy::check_connect_adm_device`'s mutex-guarded
    // lazy-init-once `adm_device` pointer; `OnceCell` is the async
    // equivalent). Unlike `conn`, never evicted: a device's admin identity
    // cannot change during a `DeviceProxy`'s lifetime, so this has no
    // staleness case to guard against, only a one-time cost to amortize.
    // See `cached_admin`.
    admin: Arc<OnceCell<AdminDevice>>,
    // The wire-fetched fallback name for a proxy built directly from an
    // IOR/corbaloc (`self.name` is `None`, so `cached_name` has nothing to
    // read) — cached the same way `admin` is, once resolved, since a
    // device's own name is exactly as invariant as its admin identity. Not
    // folded into the `name` field itself: `name` is `pub` and read
    // directly by callers today, so it stays a plain, cheap
    // `Option<String>` rather than gaining interior mutability.
    resolved_name: Arc<OnceCell<String>>,
    // `command_inout`'s per-call `DevSource` (docs/16 §A), read fresh on
    // every call via `source()`/stored via `set_source()`. Defaults to
    // `CACHE_DEV`, matching cppTango's own `Connection::Connection()`
    // (`source(Tango::CACHE_DEV)` in `devapi_base.cpp`) — not `DEV`, which
    // would silently bypass a polled command's cache on every call. Plain
    // `AtomicU8` rather than the `Mutex`/`OnceCell` this file uses
    // elsewhere: this is a set-then-read flag with no async work behind it,
    // so a lock-free store/load is both correct and simpler. `Arc`-wrapped
    // for the same reason `conn`/`admin` are — a clone of this proxy (e.g.
    // the one `cached_admin` hands back) shares the same setting rather
    // than silently forking it.
    source: Arc<AtomicU8>,
}

#[derive(Debug, Clone)]
pub enum NewError {
    Ior(IorError),
    TangoHost(TangoHostError),
    /// The IOR carried no `TAG_INTERNET_IOP` profile to connect to.
    NoIiopProfile,
    /// Device-name resolution through the Database (`DbImportDevice`) failed.
    Import(DbError),
}

impl From<IorError> for NewError {
    fn from(e: IorError) -> Self {
        NewError::Ior(e)
    }
}

impl From<TangoHostError> for NewError {
    fn from(e: TangoHostError) -> Self {
        NewError::TangoHost(e)
    }
}

impl From<DbError> for NewError {
    fn from(e: DbError) -> Self {
        NewError::Import(e)
    }
}

/// This proxy's device does not implement the IDL version an operation
/// requires (see [`DeviceProxy::require_version`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionError {
    pub required: u8,
    pub actual: u8,
}

impl DeviceProxy {
    /// Build a proxy from a stringified IOR, an IIOP corbaloc, or a device
    /// name/alias resolved through the Tango Database (`TANGO_HOST` env var,
    /// falling back to `/etc/tangorc`).
    pub async fn new(address: &str) -> Result<Self, NewError> {
        if address.starts_with("IOR:") {
            return Self::from_ior_str(address);
        }
        if address.starts_with("corbaloc:iiop:") {
            return Self::from_corbaloc_str(address);
        }
        Self::new_by_name(address).await
    }

    /// Build a proxy directly from a stringified IOR (no Database lookup).
    pub fn from_ior_str(s: &str) -> Result<Self, NewError> {
        let parsed = ior::parse(s)?;
        let idl_version = parsed.idl_version();
        let profile = parsed.endpoint().ok_or(NewError::NoIiopProfile)?.clone();
        Ok(Self::from_profile(
            profile,
            parsed.type_id,
            idl_version,
            None,
        ))
    }

    /// Build a proxy directly from an IIOP corbaloc (no Database lookup, no
    /// `type_id` — a corbaloc names an endpoint, not an interface, so its
    /// IDL version is always unknown until [`DeviceProxy::idl_version`]'s
    /// fallback applies).
    pub fn from_corbaloc_str(s: &str) -> Result<Self, NewError> {
        let profile = ior::parse_corbaloc(s)?;
        Ok(Self::from_profile(profile, String::new(), None, None))
    }

    /// Resolve `name` through the `TANGO_HOST` Database's `DbImportDevice`,
    /// then build the proxy from the returned IOR.
    async fn new_by_name(name: &str) -> Result<Self, NewError> {
        let (database_host, database_port) = tango_host::tango_host()?;
        let db = Database::from_corbaloc(&database_host, database_port)?;
        let ior = db.import_device(name).await?;
        let mut dev = Self::from_ior_str(&ior)?;
        dev.name = Some(name.to_string());
        Ok(dev)
    }

    fn from_profile(
        profile: IiopProfile,
        type_id: String,
        idl_version: Option<u8>,
        name: Option<String>,
    ) -> Self {
        DeviceProxy {
            name,
            type_id,
            host: profile.host,
            port: profile.port,
            version: profile.version,
            object_key: profile.object_key,
            idl_version,
            conn: Arc::new(Mutex::new(None)),
            admin: Arc::new(OnceCell::new()),
            resolved_name: Arc::new(OnceCell::new()),
            source: Arc::new(AtomicU8::new(DevSource::CACHE_DEV as u8)),
        }
    }

    /// The `DevSource` [`DeviceProxy::command_inout`] (and, from `Device_2`
    /// on, every version-ladder rung that carries one) will send on the
    /// *next* call — `CACHE_DEV` until [`DeviceProxy::set_source`] changes
    /// it, matching cppTango's own default (see the `source` field doc).
    pub fn source(&self) -> DevSource {
        match self.source.load(Ordering::Relaxed) {
            0 => DevSource::DEV,
            1 => DevSource::CACHE,
            _ => DevSource::CACHE_DEV,
        }
    }

    /// Sets the `DevSource` this proxy sends on every subsequent
    /// `command_inout` (and other source-gated calls), until changed again
    /// — cppTango's own `Connection::set_source`. `&self`, not `&mut self`:
    /// this is a shared, mutable proxy setting (see the `source` field
    /// doc), not part of this struct's identity.
    pub fn set_source(&self, source: DevSource) {
        self.source.store(source as u8, Ordering::Relaxed);
    }

    /// The `{host, port}` an IIOP/GIOP transport will connect to.
    pub fn endpoint(&self) -> (&str, u16) {
        (&self.host, self.port)
    }

    /// The device's Tango interface (IDL) version, e.g. `5` for `Device_5`.
    /// Falls back to [`DEFAULT_IDL_VERSION`] when the `type_id` names no
    /// version (e.g. a bare corbaloc) — every modern cppTango device is
    /// `Device_5` or later, so this is the same assumption real Tango
    /// clients make.
    pub fn idl_version(&self) -> u8 {
        self.idl_version.unwrap_or(DEFAULT_IDL_VERSION)
    }

    /// `Ok(())` if this proxy's IDL version supports an operation requiring
    /// `Device_<required>`; otherwise the shortfall, so a caller can turn it
    /// into whatever "unsupported" shape the op matrix wants.
    pub fn require_version(&self, required: u8) -> Result<(), VersionError> {
        let actual = self.idl_version();
        if actual >= required {
            Ok(())
        } else {
            Err(VersionError { required, actual })
        }
    }

    /// The op-matrix choke point (docs/18 decision 5): every `ops/` file
    /// calls this and nothing else — no op file touches a connection or
    /// does its own version-gating. `encode args → invoke(op, body,
    /// min_idl_version) → decode reply`, with the connection actor shared
    /// across every proxy pointed at the same endpoint (decision 7, via
    /// [`registry::handle_for`]) *and* persisted across every call on *this*
    /// proxy (`self.conn` — see its field doc: this is what lets a chain of
    /// calls, e.g. `DeviceProxy::lock`'s name lookup + admin lookup +
    /// `LockDevice`, land on the same physical connection, which some Tango
    /// server-side state — the admin device's per-connection client
    /// identification a lock/unlock needs — depends on).
    pub(crate) async fn invoke(
        &self,
        min_idl_version: u8,
        operation: &str,
        body: &[u8],
    ) -> Result<Reply, InvokeError> {
        self.require_version(min_idl_version)
            .map_err(InvokeError::Version)?;
        let handle = self
            .connection_handle()
            .await
            .map_err(|e| InvokeError::Io(e.to_string()))?;
        match handle.invoke(&self.object_key, operation, body).await {
            Ok(reply) => check_reply_status(reply),
            Err(e) => {
                // A connection-level failure (peer gone, actor died from an
                // idle sibling call's error, ...) invalidates the cache: the
                // *next* call reconnects instead of repeatedly handing back
                // a handle to a dead actor. Not a transparent retry of
                // *this* call — docs/18's connection.rs already names that
                // as a deliberate follow-up
                // (`set/get_transparency_reconnection`), not bundled in here.
                self.conn.lock().await.take();
                Err(InvokeError::Connection(e))
            }
        }
    }

    /// This proxy's cached connection handle, resolving and caching it on
    /// first use. The lock is only ever held across the cheap "is it
    /// already cached" check (and, once per proxy, the connect itself) —
    /// never across `handle.invoke()`'s network round trip — so concurrent
    /// calls on one proxy still pipeline over the shared connection instead
    /// of serializing through this mutex.
    async fn connection_handle(&self) -> io::Result<ConnectionHandle> {
        let mut guard = self.conn.lock().await;
        if let Some(handle) = guard.as_ref() {
            return Ok(handle.clone());
        }
        let version = giop::Version {
            major: self.version.0,
            minor: self.version.1,
        };
        let handle = registry::handle_for(&self.host, self.port, version).await?;
        *guard = Some(handle.clone());
        Ok(handle)
    }

    /// This device's own name, preferring the field [`DeviceProxy::new`]/
    /// `new_by_name` already resolved over a wire round trip — cppTango's
    /// own `Connection::device_name` member is read the same way (never
    /// re-fetched via `_get_name` once known). A proxy built directly from
    /// an IOR/corbaloc carries no name at construction and needs one wire
    /// call, cached in `resolved_name` for every call after — a device's
    /// own name is exactly as invariant as its admin identity (see
    /// `cached_admin`), so there is no reason this fallback should cost a
    /// fresh round trip on every single call either.
    pub(crate) async fn cached_name(&self) -> Result<String, InvokeError> {
        if let Some(n) = &self.name {
            return Ok(n.clone());
        }
        self.resolved_name
            .get_or_try_init(|| self.name())
            .await
            .cloned()
    }

    /// This device's admin device, resolved once and reused for this
    /// proxy's whole lifetime (see the `admin` field doc) — the async
    /// equivalent of cppTango's mutex-guarded `check_connect_adm_device`.
    /// Every `ops/polling.rs`/`locking.rs`/`logging.rs` call goes through
    /// this, not a fresh `adm_name` + `DeviceProxy::new` each time: before
    /// this cache existed, checking `is_locked()` cost four sequential
    /// round trips (`_get_name`, `_get_adm_name`, `DbImportDevice`,
    /// `DevLockStatus`) on *every single call* — a serious cost for
    /// anything polling admin state at any real rate. `AdminDevice` is
    /// `Clone` (a cheap clone of the underlying `DeviceProxy`, which is
    /// itself cheap to clone) specifically so this can hand back an owned
    /// value from the cache without forcing callers into a borrow.
    pub(crate) async fn cached_admin(&self) -> Result<AdminDevice, AdminError> {
        self.admin
            .get_or_try_init(|| async {
                let name = self.adm_name().await.map_err(AdminError::AdmName)?;
                let dev = DeviceProxy::new(&name).await.map_err(AdminError::Connect)?;
                Ok(AdminDevice(dev))
            })
            .await
            .cloned()
    }
}

/// Every reply passes through here before an op's `decode_reply` ever sees
/// it: a GIOP reply whose `reply_status` isn't `NO_EXCEPTION` carries a
/// fault, not the success body an op's `T: Cdr` expects, and decoding it as
/// one produces garbage (surfaced live: an unrecognized `get_attribute_config`
/// wildcard came back as `DevFailed`, which a `Vec<AttributeConfig_5>` decode
/// misread as a wildly wrong sequence length instead of the real fault —
/// docs/18a's sibling finding). `USER_EXCEPTION` decodes to the typed
/// `DevFailed` every op already needs to handle from real devices;
/// `SYSTEM_EXCEPTION` is CORBA's own exception shape (repo id + minor code +
/// completion status), vanishingly rare against a Tango peer but still a
/// typed value, never a panic.
fn check_reply_status(reply: Reply) -> Result<Reply, InvokeError> {
    use tango_cdr::Cdr;
    match reply.reply_status {
        giop::NO_EXCEPTION => Ok(reply),
        giop::USER_EXCEPTION => {
            let mut r = reply.body_reader();
            let repo_id = String::cdr_decode(&mut r).map_err(InvokeError::Decode)?;
            // The exception body's shape depends on *which* user exception
            // this is, not just on reply_status — a `write_attributes*`
            // failure is `MultiDevFailed` (per-item faults with an index),
            // never the plain `DevFailed` almost every other op throws.
            // Assuming `DevFailed` unconditionally here reproduces exactly
            // the docs/18a bug class (misdecoding one fault shape as
            // another), just one layer further along.
            match repo_id.as_str() {
                "IDL:Tango/DevFailed:1.0" => {
                    let failed = tango_types::generated::DevFailed::cdr_decode(&mut r)
                        .map_err(InvokeError::Decode)?;
                    Err(InvokeError::DevFailed(failed))
                }
                "IDL:Tango/MultiDevFailed:1.0" => {
                    let failed = tango_types::generated::MultiDevFailed::cdr_decode(&mut r)
                        .map_err(InvokeError::Decode)?;
                    Err(InvokeError::MultiDevFailed(failed))
                }
                other => Err(InvokeError::UnknownException(other.to_string())),
            }
        }
        giop::SYSTEM_EXCEPTION => {
            let mut r = reply.body_reader();
            let repo_id = String::cdr_decode(&mut r).map_err(InvokeError::Decode)?;
            let minor = r.u32().map_err(InvokeError::Decode)?;
            let completed = r.u32().map_err(InvokeError::Decode)?;
            Err(InvokeError::SystemException {
                repo_id,
                minor,
                completed,
            })
        }
        other => Err(InvokeError::UnexpectedReplyStatus(other)),
    }
}

/// A failure from the [`DeviceProxy::invoke`] choke point: either this
/// proxy's device is too old for the operation, or the connection/transport
/// itself failed.
#[derive(Debug, Clone)]
pub enum InvokeError {
    Version(VersionError),
    Connection(connection::InvokeError),
    Io(String),
    /// The reply body did not decode as the type an op expected.
    Decode(tango_cdr::DecodeError),
    /// A canonical value could not be projected to the wire carrier an op
    /// needs (e.g. writing an attribute whose format this proxy's target
    /// IDL version cannot express).
    Project(tango_types::canonical::ProjectError),
    /// The device answered a request for one item (one attribute name, one
    /// command) with zero items — a protocol violation, not something to
    /// index into and panic on.
    EmptyReply,
    /// The device raised a Tango exception (`DevFailed`, GIOP
    /// `USER_EXCEPTION`) instead of answering — the normal shape of "no such
    /// attribute", "command not allowed in this state", and so on.
    DevFailed(tango_types::generated::DevFailed),
    /// The device raised `MultiDevFailed` — the exception the
    /// `write_attributes*`/`write_read_attributes*` family throws instead of
    /// `DevFailed`, naming which item(s) in a multi-attribute call failed
    /// and why (e.g. writing a `READ_WITH_WRITE` attribute directly instead
    /// of its `writable_attr_name` companion).
    MultiDevFailed(tango_types::generated::MultiDevFailed),
    /// A `USER_EXCEPTION` whose repo id names an exception type this client
    /// has no decoder for.
    UnknownException(String),
    /// The peer raised a CORBA system exception (GIOP `SYSTEM_EXCEPTION`),
    /// not a `DevFailed` — a transport/ORB-level fault rather than a
    /// device-level one.
    SystemException {
        repo_id: String,
        minor: u32,
        completed: u32,
    },
    /// A GIOP reply status this client has no decoder for (e.g.
    /// `LOCATION_FORWARD`, never expected on the plain invoke path).
    UnexpectedReplyStatus(u32),
}

/// Decode a reply body as `T` — the second half of the choke point (docs/18
/// decision 5), used by every `ops/` file right after [`DeviceProxy::invoke`].
pub(crate) fn decode_reply<T: tango_cdr::Cdr>(reply: &Reply) -> Result<T, InvokeError> {
    let mut r = reply.body_reader();
    T::cdr_decode(&mut r).map_err(InvokeError::Decode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_iiop::ior::Ior;

    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        use std::pin::Pin;
        use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

        fn noop(_: *const ()) {}
        fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(std::ptr::null(), &VTABLE)
        }
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);

        let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
        let mut cx = Context::from_waker(&waker);
        let mut fut = fut;
        // SAFETY: `fut` is not moved again after this point.
        let mut fut = unsafe { Pin::new_unchecked(&mut fut) };
        loop {
            // None of this scaffold's paths actually suspend, so the first
            // poll always resolves; a `Pending` here would busy-loop forever
            // and is a bug, not a real "wait for I/O" case yet.
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn dispatches_an_ior_string_directly() {
        let ior_str = Ior::build_versioned(
            "IDL:Tango/Device_5:1.0",
            "tango-host.example.com",
            10000,
            b"sys/tg_test/1".to_vec(),
            (1, 1),
        )
        .encode();

        let dev = block_on(DeviceProxy::new(&ior_str)).expect("dispatch IOR");
        assert_eq!(dev.host, "tango-host.example.com");
        assert_eq!(dev.port, 10000);
        assert_eq!(dev.object_key, b"sys/tg_test/1");
        assert_eq!(dev.version, (1, 1));
        assert_eq!(dev.idl_version(), 5);
        assert_eq!(dev.name, None);
    }

    #[test]
    fn dispatches_a_corbaloc_string_directly() {
        let dev = block_on(DeviceProxy::new("corbaloc:iiop:localhost:10000/database"))
            .expect("dispatch corbaloc");
        assert_eq!(dev.host, "localhost");
        assert_eq!(dev.port, 10000);
        assert_eq!(dev.object_key, b"database");
        assert_eq!(dev.version, (1, 0));
        // no type_id at all from a bare corbaloc -> falls back to the default.
        assert_eq!(dev.idl_version(), 5);
    }

    #[tokio::test]
    async fn dispatches_a_bare_name_by_resolving_through_the_database() {
        // Force a deterministic, this-test-only `TANGO_HOST` (port 1: refused
        // on loopback, same trick `invoke_rejects_before_touching_the_network_
        // when_the_device_is_too_old` uses below) instead of trusting whatever
        // real Database the ambient environment might point at — a bare name
        // must not silently succeed or hang, and must not depend on the
        // machine running the tests. No other test in this crate reads or
        // writes `TANGO_HOST`, so this is not racing anyone.
        let previous = std::env::var("TANGO_HOST").ok();
        // SAFETY: restored below before this test returns; not read/written
        // concurrently by any other test.
        unsafe { std::env::set_var("TANGO_HOST", "127.0.0.1:1") };

        let result = DeviceProxy::new("sys/tg_test/1").await;

        match previous {
            Some(v) => unsafe { std::env::set_var("TANGO_HOST", v) },
            None => unsafe { std::env::remove_var("TANGO_HOST") },
        }

        assert!(
            matches!(result, Err(NewError::Import(_))),
            "expected a Database-import failure against an unreachable TANGO_HOST, got {result:?}"
        );
    }

    #[test]
    fn rejects_a_malformed_ior_string() {
        let result = block_on(DeviceProxy::new("IOR:not-valid-hex"));
        assert!(matches!(result, Err(NewError::Ior(_))));
    }

    #[test]
    fn version_guard_accepts_when_the_device_meets_the_requirement() {
        let dev = DeviceProxy {
            name: None,
            type_id: "IDL:Tango/Device_5:1.0".to_string(),
            host: "h".to_string(),
            port: 1,
            version: (1, 0),
            object_key: Vec::new(),
            idl_version: Some(5),
            conn: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            admin: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            resolved_name: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                tango_types::generated::DevSource::CACHE_DEV as u8,
            )),
        };
        assert_eq!(dev.idl_version(), 5);
        assert_eq!(dev.require_version(5), Ok(()));
        assert_eq!(dev.require_version(4), Ok(()));
    }

    #[test]
    fn version_guard_rejects_when_the_device_is_older() {
        let dev = DeviceProxy {
            name: None,
            type_id: "IDL:Tango/Device_3:1.0".to_string(),
            host: "h".to_string(),
            port: 1,
            version: (1, 0),
            object_key: Vec::new(),
            idl_version: Some(3),
            conn: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            admin: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            resolved_name: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                tango_types::generated::DevSource::CACHE_DEV as u8,
            )),
        };
        assert_eq!(
            dev.require_version(5),
            Err(VersionError {
                required: 5,
                actual: 3
            })
        );
    }

    #[test]
    fn version_guard_defaults_to_5_when_the_type_id_names_no_version() {
        let dev = DeviceProxy {
            name: None,
            type_id: String::new(),
            host: "h".to_string(),
            port: 1,
            version: (1, 0),
            object_key: Vec::new(),
            idl_version: None,
            conn: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            admin: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            resolved_name: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                tango_types::generated::DevSource::CACHE_DEV as u8,
            )),
        };
        assert_eq!(dev.idl_version(), 5);
        assert_eq!(dev.require_version(5), Ok(()));
        assert_eq!(
            dev.require_version(6),
            Err(VersionError {
                required: 6,
                actual: 5
            })
        );
    }

    #[tokio::test]
    async fn invoke_rejects_before_touching_the_network_when_the_device_is_too_old() {
        // Port 1 would refuse any real connection attempt; if the version
        // gate did not short-circuit before the registry lookup, this would
        // hang or fail with a connection error instead of `Version`.
        let dev = DeviceProxy {
            name: None,
            type_id: "IDL:Tango/Device_3:1.0".to_string(),
            host: "127.0.0.1".to_string(),
            port: 1,
            version: (1, 0),
            object_key: Vec::new(),
            idl_version: Some(3),
            conn: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            admin: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            resolved_name: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                tango_types::generated::DevSource::CACHE_DEV as u8,
            )),
        };
        let err = dev.invoke(5, "state", &[]).await.unwrap_err();
        assert!(matches!(
            err,
            InvokeError::Version(VersionError {
                required: 5,
                actual: 3
            })
        ));
    }

    #[tokio::test]
    async fn invoke_round_trips_through_the_choke_point_over_a_real_socket() {
        use tango_cdr::{ByteOrder, Cdr};
        use tango_giop::giop::{self, Version};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                if buf.len() >= giop::MSG_HEADER_SIZE {
                    let header = giop::parse_message_header(&buf).unwrap();
                    let total = giop::MSG_HEADER_SIZE + header.size as usize;
                    if buf.len() >= total {
                        buf.truncate(total);
                        break;
                    }
                }
                let n = stream.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            let parsed = giop::parse_request(&buf).unwrap();
            assert_eq!(parsed.object_key, b"sys/tg_test/1");
            assert_eq!(parsed.operation, "state");
            let reply = giop::encode_reply(
                Version::V1_0,
                ByteOrder::Little,
                parsed.request_id,
                giop::NO_EXCEPTION,
                |w| 5i32.cdr_encode(w),
            );
            stream.write_all(&reply).await.unwrap();
        });

        let dev = DeviceProxy {
            name: None,
            type_id: "IDL:Tango/Device_5:1.0".to_string(),
            host: "127.0.0.1".to_string(),
            port,
            version: (1, 0),
            object_key: b"sys/tg_test/1".to_vec(),
            idl_version: Some(5),
            conn: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            admin: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            resolved_name: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                tango_types::generated::DevSource::CACHE_DEV as u8,
            )),
        };
        let reply = dev.invoke(5, "state", &[]).await.expect("invoke");
        assert_eq!(reply.reply_status, giop::NO_EXCEPTION);
        let mut r = reply.body_reader();
        assert_eq!(i32::cdr_decode(&mut r).unwrap(), 5);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn invoke_surfaces_a_dev_failed_instead_of_misdecoding_the_exception_body() {
        use tango_cdr::{ByteOrder, Cdr};
        use tango_giop::giop::Version;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                if buf.len() >= giop::MSG_HEADER_SIZE {
                    let header = giop::parse_message_header(&buf).unwrap();
                    let total = giop::MSG_HEADER_SIZE + header.size as usize;
                    if buf.len() >= total {
                        buf.truncate(total);
                        break;
                    }
                }
                let n = stream.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            let parsed = giop::parse_request(&buf).unwrap();

            let reply = giop::encode_reply(
                Version::V1_0,
                ByteOrder::Little,
                parsed.request_id,
                giop::USER_EXCEPTION,
                |w| {
                    "IDL:Tango/DevFailed:1.0".to_string().cdr_encode(w);
                    tango_types::generated::DevFailed {
                        errors: vec![tango_types::generated::DevError {
                            reason: "API_AttrNotFound".to_string(),
                            severity: tango_types::generated::ErrSeverity::ERR,
                            desc: "nope attribute not found".to_string(),
                            origin: "test".to_string(),
                        }],
                    }
                    .cdr_encode(w);
                },
            );
            stream.write_all(&reply).await.unwrap();
        });

        let dev = DeviceProxy {
            name: None,
            type_id: "IDL:Tango/Device_5:1.0".to_string(),
            host: "127.0.0.1".to_string(),
            port,
            version: (1, 0),
            object_key: b"sys/tg_test/1".to_vec(),
            idl_version: Some(5),
            conn: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            admin: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            resolved_name: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                tango_types::generated::DevSource::CACHE_DEV as u8,
            )),
        };
        let err = dev.invoke(5, "state", &[]).await.unwrap_err();
        match err {
            InvokeError::DevFailed(failed) => {
                assert_eq!(failed.errors.len(), 1);
                assert_eq!(failed.errors[0].reason, "API_AttrNotFound");
            }
            other => panic!("expected DevFailed, got {other:?}"),
        }

        server.await.unwrap();
    }

    /// `cached_name`'s `OnceCell::get_or_try_init` must not poison the cell
    /// on a failed first attempt (a load-bearing assumption about tokio's
    /// `OnceCell` this crate never had a test for — see docs/18b): a
    /// transient failure resolving this device's name should not
    /// permanently break every later call on the same proxy. First
    /// `_get_name` reply here is a garbage body that fails `String` CDR
    /// decode (not a connection-level failure — `invoke`'s own error path,
    /// which evicts `self.conn`, is deliberately not what's under test
    /// here); the second is a valid name. A third call must reuse the
    /// cached value with no further wire request — proven the same way
    /// `ops/polling.rs`'s cache test proves it: the server only answers two
    /// requests and then returns, so a third `_get_name` would fail (or
    /// hang) against a peer that already went away.
    #[tokio::test]
    async fn cached_name_retries_after_a_transient_decode_failure_then_caches() {
        use tango_cdr::{ByteOrder, Cdr};
        use tango_giop::giop::{self, Version};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        async fn read_full_message(
            stream: &mut tokio::net::TcpStream,
            buf: &mut Vec<u8>,
        ) -> Vec<u8> {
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

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();

            // 1st `_get_name`: a body that is not a valid CDR string at
            // all — a bare `u32` length prefix (999_999) with no bytes
            // behind it, so `dec_string`'s length guard rejects it cleanly
            // rather than this test relying on an I/O-level failure.
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "_get_name");
            let garbage = giop::encode_reply(
                Version::V1_0,
                ByteOrder::Little,
                req.request_id,
                giop::NO_EXCEPTION,
                |w| w.u32(999_999),
            );
            stream.write_all(&garbage).await.unwrap();

            // 2nd `_get_name`: a real name.
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "_get_name");
            let ok = giop::encode_reply(
                Version::V1_0,
                ByteOrder::Little,
                req.request_id,
                giop::NO_EXCEPTION,
                |w| "sys/tg_test/1".to_string().cdr_encode(w),
            );
            stream.write_all(&ok).await.unwrap();
        });

        // `name: None` (built from a corbaloc, not a resolved device name):
        // `cached_name` has nothing to read and must hit the wire.
        let dev =
            DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/dev/a/1"))
                .unwrap();

        dev.cached_name()
            .await
            .expect_err("first call should surface the decode failure, not silently succeed");
        assert_eq!(
            dev.cached_name()
                .await
                .expect("second call should retry and succeed"),
            "sys/tg_test/1"
        );
        assert_eq!(
            dev.cached_name()
                .await
                .expect("third call should reuse the cache"),
            "sys/tg_test/1"
        );

        server.await.unwrap();
    }
}
