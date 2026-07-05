//! Discovery, starting and ending at the `Database`: `find_devices("*")` is
//! the only place any device name enters this app — split on `/` for the
//! domain/family/member tree Jive shows, and fed straight into
//! `DeviceProxy::new` per name. Nothing here names a device, attribute, or
//! command; the whole app is driven by whatever the Database currently
//! knows.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use tokio::sync::RwLock;

use tango_client::{Database, DeviceProxy};

use crate::events::{EventHub, UiBatchConfig};

/// `TANGO_HOST`, resolved the same way every Tango client does (this demo
/// only implements the env-var half `tango-client` itself falls back from —
/// good enough for a local run; point `TANGO_HOST` at whatever Database you
/// want this to browse).
///
/// If it was unset, this **writes the resolved value back into the
/// process's own environment** before returning — not just cosmetic.
/// `DeviceProxy::new_by_name` (called once per device, every `rescan`) does
/// not take a host/port from us at all: it independently calls
/// `tango-client`'s own private `tango_host()` to build *its own* `Database`
/// handle for the `DbImportDevice` lookup. Found live: with `TANGO_HOST`
/// genuinely unset and no `/etc/tangorc`, `find_devices("*")` (which does
/// use our resolved `(host, port)` directly) would still return every
/// registered name, but every single `DeviceProxy::new(name)` afterwards
/// failed with `NewError::TangoHost(NotFound)` — the two resolutions
/// silently disagreed, so discovery quietly produced zero *connected*
/// devices with no top-level error to explain why. Setting the env var here
/// once, up front, makes every later independent resolution — ours and
/// every call inside `tango-client` — agree by construction.
pub fn tango_host() -> (String, u16) {
    let raw = std::env::var("TANGO_HOST").unwrap_or_else(|_| {
        let fallback = "127.0.0.1:10000";
        eprintln!("TANGO_HOST not set; defaulting to {fallback}");
        // SAFETY: called once, synchronously, before any other thread or
        // task in this process has started (the very first line of
        // `AppState::new`, itself the first thing `main` awaits).
        unsafe { std::env::set_var("TANGO_HOST", fallback) };
        fallback.to_string()
    });
    let first = raw.split(',').next().unwrap_or(&raw);
    let (host, port) = first
        .split_once(':')
        .unwrap_or_else(|| panic!("TANGO_HOST must be host:port, got {raw:?}"));
    (
        host.to_string(),
        port.parse()
            .unwrap_or_else(|_| panic!("bad port in TANGO_HOST: {raw:?}")),
    )
}

/// One successfully connected device, cached so repeated API calls (and
/// event subscriptions) reuse the same `DeviceProxy` — and so its connection
/// (docs/18 decision 7) is held for as long as this app cares about the
/// device, not reconnected per request.
pub struct DeviceEntry {
    pub proxy: DeviceProxy,
}

/// A registered-but-unreachable device found by the same `find_devices("*")`
/// sweep (not exported, or its server is down) — kept so the tree can show
/// it as offline instead of silently dropping it.
#[derive(Debug, Clone)]
pub struct DeviceFailure {
    pub name: String,
    pub error: String,
}

pub struct AppState {
    pub host: String,
    pub port: u16,
    pub db: Database,
    pub devices: RwLock<HashMap<String, DeviceEntry>>,
    pub failures: RwLock<Vec<DeviceFailure>>,
    pub pump: Arc<tango_pump::Pump>,
    pub events: EventHub,
}

/// Read one pump knob from `TANGO_WEBVIEW_<NAME>`, falling back to the
/// documented default — the pipeline's shape is deploy-time configuration,
/// not per-request parameters (the pump batches globally; docs/19).
fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

impl AppState {
    pub async fn new() -> Arc<Self> {
        let (host, port) = tango_host();
        let db = Database::from_corbaloc(&host, port).expect("build Database proxy");

        // One pump for the whole app (docs/19): starts with zero
        // subscriptions — every one is added/removed at runtime by the
        // browser through `EventHub`.
        let pump = Arc::new(
            tango_pump::PumpBuilder::new()
                .batch(
                    env_u64("TANGO_WEBVIEW_BATCH_ROWS", 256) as usize,
                    std::time::Duration::from_millis(env_u64("TANGO_WEBVIEW_BATCH_AGE_MS", 250)),
                )
                .sink_capacity(env_u64("TANGO_WEBVIEW_SINK_CAPACITY", 65_536) as usize)
                .subscribe_concurrency(env_u64("TANGO_WEBVIEW_SUBSCRIBE_CONCURRENCY", 8) as usize)
                .keepalive_interval(std::time::Duration::from_secs(env_u64(
                    "TANGO_WEBVIEW_KEEPALIVE_S",
                    200,
                )))
                .retry_interval(std::time::Duration::from_secs(env_u64(
                    "TANGO_WEBVIEW_RETRY_S",
                    5,
                )))
                .live_tap(4096)
                // No `.conflated_tap(...)`: this app has nothing that reads
                // `Pump::conflated_feed()`. Building that tap anyway would
                // cost real CPU for zero benefit — `tango-pump`'s dispatch
                // unconditionally builds a per-batch `HashSet` and clones+
                // sends an `Arc<Event>` per distinct attribute in the batch
                // whenever `PumpBuilder::conflated_tap` was called at all,
                // regardless of whether any receiver is ever subscribed.
                .last_values()
                .start(),
        );

        let state = Arc::new(AppState {
            host,
            port,
            db,
            devices: RwLock::new(HashMap::new()),
            failures: RwLock::new(Vec::new()),
            events: EventHub::new(
                Arc::clone(&pump),
                UiBatchConfig {
                    // The "page refresh rate": how many events one SSE
                    // message can coalesce, and how long the bridge waits
                    // for more before flushing what it has. `_AGE_MS=0`
                    // disables coalescing (one SSE message per event).
                    max_rows: env_u64("TANGO_WEBVIEW_UI_BATCH_ROWS", 500) as usize,
                    max_age: std::time::Duration::from_millis(env_u64(
                        "TANGO_WEBVIEW_UI_BATCH_AGE_MS",
                        100,
                    )),
                },
            ),
            pump,
        });
        state.rescan().await;
        state
    }

    /// Re-run discovery from the Database: every registered device name
    /// (`find_devices("*")`), connected with its own `DeviceProxy::new` —
    /// devices that fail to connect (not exported, server down) are recorded
    /// as failures rather than aborting the whole scan, so one dead device
    /// server never hides the rest of the tree.
    pub async fn rescan(&self) {
        let names = match self.db.find_devices("*").await {
            Ok(names) => names,
            Err(e) => {
                eprintln!("rescan: find_devices failed: {e:?}");
                return;
            }
        };

        let mut devices = HashMap::new();
        let mut failures = Vec::new();
        for name in names {
            match DeviceProxy::new(&name).await {
                Ok(proxy) => {
                    devices.insert(name, DeviceEntry { proxy });
                }
                Err(e) => failures.push(DeviceFailure {
                    name,
                    error: format!("{e:?}"),
                }),
            }
        }

        *self.devices.write().await = devices;
        *self.failures.write().await = failures;
    }

    pub async fn device(&self, name: &str) -> Option<DeviceProxy> {
        self.devices.read().await.get(name).map(|e| e.proxy.clone())
    }

    /// The domain/family/member tree plus every currently-unreachable name,
    /// exactly as `find_devices("*")` returned them — nothing renamed or
    /// filtered. Each online device's `state` is fetched fresh (not cached
    /// from discovery time) so the sidebar reads as live network health, not
    /// a snapshot of whatever was true at the last rescan.
    pub async fn tree(&self) -> serde_json::Value {
        let devices = self.devices.read().await;
        let failures = self.failures.read().await;

        // BTreeMap throughout: alphabetical, stable ordering with no sort
        // step of our own.
        let mut tree: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
        let mut flat: Vec<String> = devices.keys().cloned().collect();
        flat.sort();

        // A bounded per-device timeout on top of tango-client's own
        // connect timeout: belt-and-suspenders so one slow *reply* (not
        // just a slow connect) can never stall the whole sidebar for every
        // other device.
        let states = futures_util::future::join_all(flat.iter().map(|name| {
            let proxy = devices[name].proxy.clone();
            async move {
                tokio::time::timeout(std::time::Duration::from_secs(5), proxy.state())
                    .await
                    .ok()?
                    .ok()
                    .map(|s| format!("{s:?}"))
            }
        }))
        .await;
        let state_by_name: HashMap<&String, &Option<String>> =
            flat.iter().zip(states.iter()).collect();

        for name in &flat {
            let mut parts = name.splitn(3, '/');
            let domain = parts.next().unwrap_or(name).to_string();
            let family = parts.next().unwrap_or("").to_string();
            let member = parts.next().unwrap_or("").to_string();
            tree.entry(domain)
                .or_default()
                .entry(family)
                .or_default()
                .push(member);
        }

        serde_json::json!({
            "tree": tree,
            "flat": flat,
            "states": state_by_name,
            "offline": failures.iter().map(|f| serde_json::json!({"name": f.name, "error": f.error})).collect::<Vec<_>>(),
        })
    }
}
