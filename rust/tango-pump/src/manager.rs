//! Subscription lifecycle for the whole pipeline, in one task — the role
//! cppTango splits between its `KeepAliveThread` and every caller's own
//! retry loops, and `PullIngestor` rebuilt as
//! `retry_inactive_subscriptions`/`activate_subscriptions_concurrently`:
//!
//! - **bulk subscribe**: pending attributes are grouped per device (one
//!   proxy/admin resolution per device, like `PullIngestor` groups per
//!   `DeviceProxy`) and subscribed with bounded concurrency
//!   (`buffer_unordered`) — thousands of attributes connect in parallel
//!   without stampeding the Database or one slow server serializing the
//!   rest.
//! - **retry**: any attribute that fails to subscribe (device down, not
//!   exported, not polled yet) is retried on a fixed interval forever —
//!   `subscribe_event_stateless`'s semantics, without one supervisor task
//!   per attribute: one manager owns every subscription's state.
//! - **heartbeat-loss rebuild**: the pump reports every synthetic
//!   `API_EventTimeout` it drains ([`ManagerMsg::Lost`]); the old actor
//!   subscription is unsubscribed *before* re-subscribing (or the topic
//!   would end up with two sink targets and every event delivered twice)
//!   and the attribute goes back to pending.
//! - **keep-alive**: a Tango server expires event subscriptions that are
//!   never re-confirmed (docs/18 axis 3 §3's gap — liveness was purely
//!   passive until [`tango_client::DeviceProxy::confirm_event_subscription`]),
//!   so every live subscription is re-confirmed on an interval well inside
//!   the server's timeout. The confirmation's reply doubles as a restart
//!   detector: a rendezvous that differs from the previous confirmation
//!   means the server came back somewhere else, so the subscription is
//!   rebuilt even if the heartbeat-loss event was dropped by a full sink
//!   during an overload — the safety net for the one in-band signal this
//!   pipeline is allowed to lose.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior};

use tango_client::{DeviceProxy, EventRendezvous, EventType, SinkHandle, SubscriptionId};

use crate::metrics::PumpMetrics;
use crate::AttrSpec;

/// A subscription's stable public identity for the pipeline's whole
/// lifetime: minted by [`ManagerMsg::Add`] (or at build time for the
/// builder's initial specs) and never reused, surviving however many times
/// the underlying wire subscription is torn down and rebuilt — the same
/// stable-outer-id design `subscribe_event_stateless` uses, without a
/// slotmap since the manager is the only allocator.
pub type EntryId = u64;

/// One subscription's spec and current condition, as reported by
/// [`crate::Pump::subscriptions`].
#[derive(Debug, Clone)]
pub struct SubscriptionInfo {
    pub id: EntryId,
    pub device: String,
    pub attr: String,
    pub event_type: EventType,
    /// Whether a wire subscription is currently established (`false` while
    /// pending: initial connect not yet succeeded, or rebuilding after a
    /// heartbeat loss / keep-alive restart detection).
    pub live: bool,
}

/// What the pump and the [`crate::Pump`] handle tell the manager. `Lost` is
/// the pump's internal heartbeat-loss report; the rest are the public
/// runtime add/remove/list API (subscriptions are not fixed at `start()` —
/// an interactive consumer like `tango-webview`, or an archiver reloading
/// its attribute list, changes the set while the pipeline runs).
pub(crate) enum ManagerMsg {
    Lost(SubscriptionId),
    Add {
        spec: AttrSpec,
        reply: oneshot::Sender<EntryId>,
    },
    Remove {
        id: EntryId,
        reply: oneshot::Sender<bool>,
    },
    List {
        reply: oneshot::Sender<Vec<SubscriptionInfo>>,
    },
}

/// How often the manager checks for pending subscriptions whose retry time
/// has come — the granularity of retries, not their pace (that is
/// [`ManagerConfig::retry_interval`]).
const RETRY_CHECK_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct ManagerConfig {
    pub subscribe_concurrency: usize,
    pub retry_interval: Duration,
    pub keepalive_interval: Duration,
}

enum Status {
    Pending {
        next_retry: Instant,
    },
    Live {
        id: SubscriptionId,
        /// The rendezvous the last keep-alive confirmation answered with;
        /// `None` until the first confirmation (a restart in that first
        /// window is caught by heartbeat loss, the primary signal).
        rendezvous: Option<EventRendezvous>,
    },
}

struct Entry {
    spec: AttrSpec,
    status: Status,
}

struct State {
    /// Every subscription this pipeline maintains, keyed by its stable
    /// [`EntryId`]. A map, not a `Vec`: entries are added and removed at
    /// runtime ([`ManagerMsg::Add`]/[`ManagerMsg::Remove`]).
    entries: HashMap<EntryId, Entry>,
    next_entry_id: EntryId,
    /// Live wire-subscription id → owning entry.
    by_id: HashMap<SubscriptionId, EntryId>,
    /// One cached proxy per device (lowercased name). Evicted whenever a
    /// subscribe attempt for that device fails: the cached proxy may be the
    /// problem (a device that restarted on a new endpoint leaves its old
    /// IOR dead), and `DeviceProxy::new` re-imports from the Database — the
    /// same "fresh proxy every retry" behavior `PullIngestor`'s
    /// `activate_subscriptions_concurrently` gets by constructing one each
    /// pass, paid only on failure here.
    proxies: HashMap<String, DeviceProxy>,
}

impl State {
    fn add(&mut self, spec: AttrSpec) -> EntryId {
        let id = self.next_entry_id;
        self.next_entry_id += 1;
        self.entries.insert(
            id,
            Entry {
                spec,
                status: Status::Pending {
                    next_retry: Instant::now(),
                },
            },
        );
        id
    }
}

pub(crate) async fn run_manager(
    specs: Vec<AttrSpec>,
    sink: SinkHandle,
    mut rx: mpsc::Receiver<ManagerMsg>,
    mut shutdown: watch::Receiver<bool>,
    cfg: ManagerConfig,
    metrics: Arc<PumpMetrics>,
) {
    let now = Instant::now();
    let mut state = State {
        entries: HashMap::new(),
        next_entry_id: 1,
        by_id: HashMap::new(),
        proxies: HashMap::new(),
    };
    for spec in specs {
        state.add(spec);
    }

    let mut retry_tick = tokio::time::interval(RETRY_CHECK_INTERVAL);
    retry_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // `interval_at`: a plain `interval` fires its first tick immediately,
    // which would confirm subscriptions created milliseconds ago.
    let mut keepalive_tick =
        tokio::time::interval_at(now + cfg.keepalive_interval, cfg.keepalive_interval);
    keepalive_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            // `changed()` erroring means the `Pump` handle was dropped
            // without an explicit shutdown — same signal.
            _ = shutdown.changed() => return,
            Some(msg) = rx.recv() => match msg {
                ManagerMsg::Lost(id) => handle_lost(&mut state, &sink, &metrics, id),
                ManagerMsg::Add { spec, reply } => {
                    let _ = reply.send(state.add(spec));
                    // Don't leave an interactive caller waiting out the
                    // retry tick for its very first connect attempt.
                    subscribe_pass(&mut state, &sink, &cfg, &metrics).await;
                }
                ManagerMsg::Remove { id, reply } => {
                    let _ = reply.send(handle_remove(&mut state, &sink, &metrics, id));
                }
                ManagerMsg::List { reply } => {
                    let mut infos: Vec<SubscriptionInfo> = state
                        .entries
                        .iter()
                        .map(|(id, e)| SubscriptionInfo {
                            id: *id,
                            device: e.spec.device.clone(),
                            attr: e.spec.attr.clone(),
                            event_type: e.spec.event_type,
                            live: matches!(e.status, Status::Live { .. }),
                        })
                        .collect();
                    infos.sort_by_key(|i| i.id);
                    let _ = reply.send(infos);
                }
            },
            _ = retry_tick.tick() => subscribe_pass(&mut state, &sink, &cfg, &metrics).await,
            _ = keepalive_tick.tick() => keepalive_pass(&mut state, &sink, &cfg, &metrics).await,
        }
    }
}

fn handle_lost(state: &mut State, sink: &SinkHandle, metrics: &PumpMetrics, id: SubscriptionId) {
    // An id the manager no longer tracks is a stale report (already rebuilt
    // via keep-alive, or a duplicate loss from a later batch) — ignore.
    let Some(entry_id) = state.by_id.remove(&id) else {
        return;
    };
    sink.unsubscribe(id);
    if let Some(entry) = state.entries.get_mut(&entry_id) {
        entry.status = Status::Pending {
            // Retry immediately once — the heartbeat timeout already waited
            // ~20s, the server may long since be back; failures from here
            // pace themselves at `retry_interval`.
            next_retry: Instant::now(),
        };
    }
    metrics.active_subscriptions.fetch_sub(1, Ordering::Relaxed);
    metrics.heartbeat_losses.fetch_add(1, Ordering::Relaxed);
}

fn handle_remove(state: &mut State, sink: &SinkHandle, metrics: &PumpMetrics, id: EntryId) -> bool {
    let Some(entry) = state.entries.remove(&id) else {
        return false;
    };
    if let Status::Live { id: sub_id, .. } = entry.status {
        sink.unsubscribe(sub_id);
        state.by_id.remove(&sub_id);
        metrics.active_subscriptions.fetch_sub(1, Ordering::Relaxed);
    }
    true
}

/// One device's work order for a concurrent pass: entry ids plus
/// everything the spawned future needs owned (no borrows of `State` may
/// cross `buffer_unordered`).
struct DeviceJob {
    dev_key: String,
    device: String,
    proxy: Option<DeviceProxy>,
    attrs: Vec<(EntryId, String, EventType)>,
}

/// Group entries selected by `filter` per device, carrying each device's
/// cached proxy (if any) into the job.
fn device_jobs(state: &State, filter: impl Fn(&Entry) -> bool) -> Vec<DeviceJob> {
    let mut by_dev: HashMap<String, DeviceJob> = HashMap::new();
    for (entry_id, entry) in &state.entries {
        if !filter(entry) {
            continue;
        }
        let dev_key = entry.spec.device.to_ascii_lowercase();
        by_dev
            .entry(dev_key.clone())
            .or_insert_with(|| DeviceJob {
                proxy: state.proxies.get(&dev_key).cloned(),
                dev_key,
                device: entry.spec.device.clone(),
                attrs: Vec::new(),
            })
            .attrs
            .push((*entry_id, entry.spec.attr.clone(), entry.spec.event_type));
    }
    by_dev.into_values().collect()
}

async fn subscribe_pass(
    state: &mut State,
    sink: &SinkHandle,
    cfg: &ManagerConfig,
    metrics: &PumpMetrics,
) {
    let now = Instant::now();
    let jobs = device_jobs(
        state,
        |e| matches!(&e.status, Status::Pending { next_retry } if *next_retry <= now),
    );
    if jobs.is_empty() {
        return;
    }

    // Per device: resolve (or reuse) the proxy once, then subscribe its
    // attributes sequentially — devices run concurrently, bounded.
    let results = stream::iter(jobs.into_iter().map(|job| {
        let sink = sink.clone();
        async move {
            let proxy = match job.proxy {
                Some(p) => Ok(p),
                None => DeviceProxy::new(&job.device)
                    .await
                    .map_err(|e| format!("{e:?}")),
            };
            match proxy {
                Ok(proxy) => {
                    let mut subs = Vec::with_capacity(job.attrs.len());
                    for (i, attr, event_type) in job.attrs {
                        let r = proxy
                            .subscribe_event_into(&attr, event_type, &sink)
                            .await
                            .map_err(|e| format!("{e:?}"));
                        subs.push((i, r));
                    }
                    (job.dev_key, Some(proxy), subs)
                }
                Err(e) => {
                    let subs = job
                        .attrs
                        .into_iter()
                        .map(|(i, _, _)| (i, Err(e.clone())))
                        .collect();
                    (job.dev_key, None, subs)
                }
            }
        }
    }))
    .buffer_unordered(cfg.subscribe_concurrency.max(1))
    .collect::<Vec<_>>()
    .await;

    let retry_at = Instant::now() + cfg.retry_interval;
    for (dev_key, proxy, subs) in results {
        let mut any_failed = proxy.is_none();
        for (entry_id, result) in subs {
            // The entry may have been `Remove`d between pass start and here
            // only in theory (the manager is one task, and this pass runs to
            // completion inside one select arm) — but a subscription that
            // succeeded for a vanished entry must still be unsubscribed, so
            // handle it rather than assume.
            let Some(entry) = state.entries.get_mut(&entry_id) else {
                if let Ok(id) = result {
                    sink.unsubscribe(id);
                }
                continue;
            };
            match result {
                Ok(id) => {
                    entry.status = Status::Live {
                        id,
                        rendezvous: None,
                    };
                    state.by_id.insert(id, entry_id);
                    metrics.active_subscriptions.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    any_failed = true;
                    eprintln!(
                        "tango-pump: subscribe {}/{} failed (retry in {:?}): {e}",
                        entry.spec.device, entry.spec.attr, cfg.retry_interval
                    );
                    entry.status = Status::Pending {
                        next_retry: retry_at,
                    };
                    metrics.subscribe_failures.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        match (proxy, any_failed) {
            // Only cache a proxy whose whole group subscribed: a failure
            // may mean this proxy points at a dead endpoint, and the next
            // pass should re-import rather than retry through it.
            (Some(p), false) => {
                state.proxies.insert(dev_key, p);
            }
            _ => {
                state.proxies.remove(&dev_key);
            }
        }
    }
}

async fn keepalive_pass(
    state: &mut State,
    sink: &SinkHandle,
    cfg: &ManagerConfig,
    metrics: &PumpMetrics,
) {
    let jobs = device_jobs(state, |e| matches!(&e.status, Status::Live { .. }));
    if jobs.is_empty() {
        return;
    }

    let results = stream::iter(jobs.into_iter().map(|job| async move {
        let Some(proxy) = job.proxy else {
            // Live subscription but no cached proxy (the device group had a
            // later failure evict it): skip this round rather than paying a
            // re-import here — the next subscribe pass will restore it.
            return Vec::new();
        };
        let mut confirms = Vec::with_capacity(job.attrs.len());
        for (i, attr, event_type) in job.attrs {
            let r = proxy.confirm_event_subscription(&attr, event_type).await;
            confirms.push((i, r));
        }
        confirms
    }))
    .buffer_unordered(cfg.subscribe_concurrency.max(1))
    .collect::<Vec<_>>()
    .await;

    let now = Instant::now();
    for (entry_id, result) in results.into_iter().flatten() {
        let Some(entry) = state.entries.get_mut(&entry_id) else {
            continue; // removed while this pass was in flight
        };
        let Status::Live { id, rendezvous } = &mut entry.status else {
            continue; // rebuilt/lost while this pass was in flight
        };
        match result {
            Ok(fresh) => match rendezvous {
                Some(previous) if *previous != fresh => {
                    // The server answered from a different rendezvous than
                    // last time: it restarted, and the actor subscription
                    // points at the old, dead publisher. Rebuild.
                    let id = *id;
                    sink.unsubscribe(id);
                    state.by_id.remove(&id);
                    entry.status = Status::Pending { next_retry: now };
                    metrics.active_subscriptions.fetch_sub(1, Ordering::Relaxed);
                    metrics.keepalive_rebuilds.fetch_add(1, Ordering::Relaxed);
                }
                _ => *rendezvous = Some(fresh),
            },
            Err(_) => {
                // Unreachable at confirm time — the heartbeat machinery is
                // the authority on whether this subscription is actually
                // dead; a confirm failure alone doesn't tear anything down.
                metrics.keepalive_failures.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
