//! docs/16 §A "Group" — client-side fan-out across many devices (docs/18
//! post-C9 gap analysis). A Rust-shaped design, not a line-for-line port of
//! cppTango's `Group`/`GroupElement`/`GroupInternal` trio:
//!
//! - **The hierarchy is a plain enum**, not an inheritance hierarchy over a
//!   shared `GroupElement` base with virtual dispatch. `Member::Device` /
//!   `Member::Group` is Rust's native way to say "exactly one of these two
//!   kinds" — no vtable, no `is_device_i()`/`is_group_i()` runtime tag
//!   pretending to be one.
//! - **No shared ownership or locking.** `DeviceProxy` and `Group` are
//!   already cheap to `Clone` (`DeviceProxy` is `Arc`-backed internally), so
//!   a `Group` owns its members by value in a plain `Vec`. cppTango's raw
//!   `GroupElement*` hierarchy needs a mutex around the element vector
//!   (`TANGO_GROUP_HAS_THREAD_SAFE_IMPL`) and manual double-free-avoidance
//!   ceremony (`delete_group_element`'s wrapper/impl dance) purely because
//!   C++ has no borrow checker; neither is needed here. Attaching a group to
//!   itself (a cycle) is also structurally impossible — you cannot move a
//!   value into itself — where cppTango must check for it at runtime
//!   (`g->get_group_i(get_name()) == this`).
//! - **Tree walking and I/O fan-out are separate.** Every fan-out op
//!   (`ping`/`command_inout`/`read_attribute`/`write_attribute`) first
//!   flattens the participating devices into one `Vec` via a plain
//!   (synchronous, non-async) recursive walk (`leaves`), then issues one
//!   flat `join_all` over that list. cppTango conflates the walk and the
//!   call in the same recursive virtual method
//!   (`GroupElement::command_inout_asynch_i`), which is also why it needs a
//!   pseudo-asynch-request-id table (`arp`) to gather replies back up
//!   through the recursion. We don't need either: no recursive `async fn`
//!   (which would need boxing anyway), and no bookkeeping table — `join_all`
//!   already preserves order.
//! - **One reply type via `Option<Result<T, E>>`**, not three near-identical
//!   classes (`GroupReply`/`GroupCmdReply`/`GroupAttrReply`) plus a
//!   process-wide `enable_exception` static deciding whether a failure
//!   throws or must be checked. See [`GroupReply`].
//!
//! Deliberately **not** built this pass (left for a follow-up if ever
//! needed): the positional per-device-argument fan-out (cppTango's
//! `command_inout(name, Vec<DeviceData>)`/`write_attribute(name, Vec<T>)`
//! overloads, matching values to devices by `get_device_list` order) — the
//! smallest and most niche of the six gaps docs/18 catalogued, since it
//! needs "a priori perfect knowledge of device order" even in cppTango's own
//! docs. Also not built: the cppTango `*_asynch`/`*_reply` calling
//! convention — it collapses into the plain `async fn`s below exactly the
//! way docs/18 decision 4 already collapsed it for `DeviceProxy` (await
//! inline for "synchronous" use, or `tokio::spawn` the call yourself for
//! fire-and-forget).

use futures_util::future::join_all;
use tango_types::canonical::Attribute;
use tango_types::generated::TangoAny;

use crate::db::{Database, DbError};
use crate::device_proxy::{DeviceProxy, InvokeError, NewError};
use crate::tango_host::{self, TangoHostError};

/// A [`Group`]'s direct child: either a device leaf or a nested sub-group.
/// Both carry their own `enabled` flag (cppTango: any element, device or
/// whole sub-group, can be excluded from group-wide operations without
/// being removed from the hierarchy).
enum Member {
    Device {
        name: String,
        enabled: bool,
        proxy: DeviceProxy,
    },
    Group {
        name: String,
        enabled: bool,
        group: Group,
    },
}

impl Member {
    fn name(&self) -> &str {
        match self {
            Member::Device { name, .. } | Member::Group { name, .. } => name,
        }
    }

    fn enabled(&self) -> bool {
        match self {
            Member::Device { enabled, .. } | Member::Group { enabled, .. } => *enabled,
        }
    }

    fn set_enabled(&mut self, value: bool) {
        match self {
            Member::Device { enabled, .. } | Member::Group { enabled, .. } => *enabled = value,
        }
    }
}

/// A failure from [`Group::add`] — resolving a device name/pattern needs the
/// Database (for a `*`-wildcard) and/or [`DeviceProxy::new`] (for the
/// device itself), both of which are already fallible.
#[derive(Debug, Clone)]
pub enum GroupError {
    TangoHost(TangoHostError),
    Db(DbError),
    NewDevice(NewError),
}

impl From<TangoHostError> for GroupError {
    fn from(e: TangoHostError) -> Self {
        GroupError::TangoHost(e)
    }
}

impl From<DbError> for GroupError {
    fn from(e: DbError) -> Self {
        GroupError::Db(e)
    }
}

impl From<NewError> for GroupError {
    fn from(e: NewError) -> Self {
        GroupError::NewDevice(e)
    }
}

/// One device's outcome from a fan-out call — cppTango's `GroupReply`/
/// `GroupCmdReply`/`GroupAttrReply` (three classes, `has_failed()` +
/// `group_element_enabled()` as two separate booleans, plus a process-wide
/// `GroupReply::enable_exception` static switching "return this" vs
/// "throw") collapsed into one generic type. `Option<Result<T, InvokeError>>`
/// already says everything that trio needed a class hierarchy and a global
/// toggle to express: `None` is "skipped, disabled", `Some(Err(_))` is
/// "attempted and failed", `Some(Ok(_))` is "attempted and succeeded" — and
/// the caller reacts with the tools already in std (`?`, `.unwrap()`, a
/// `match`), not a mode flag that changes what every other caller in the
/// process sees.
///
/// A failed or disabled device never shrinks the batch: fan-out always
/// returns exactly one `GroupReply` per participating device, in
/// [`Group::get_device_list`] order.
#[derive(Debug, Clone)]
pub struct GroupReply<T> {
    pub device: String,
    pub result: Option<Result<T, InvokeError>>,
}

impl<T> GroupReply<T> {
    /// The device was disabled — no call was even attempted.
    pub fn is_skipped(&self) -> bool {
        self.result.is_none()
    }

    pub fn is_ok(&self) -> bool {
        matches!(self.result, Some(Ok(_)))
    }

    pub fn is_err(&self) -> bool {
        matches!(self.result, Some(Err(_)))
    }
}

/// Client fan-out across many devices — cppTango's `Group` (docs/16 §A). A
/// tree: a `Group` can hold both device leaves and nested sub-groups, and
/// every op has an `fwd` flag selecting whether it walks into sub-groups
/// (the default in cppTango) or stays scoped to this level's direct
/// children.
pub struct Group {
    name: String,
    members: Vec<Member>,
}

/// One flattened device leaf, produced by [`Group::leaves`] — the single
/// place tree recursion happens for every fan-out op below. Building this
/// list is a plain synchronous walk; the actual I/O is one flat `join_all`
/// over it, regardless of how many levels of sub-group it came from.
struct Leaf<'a> {
    device: &'a str,
    proxy: &'a DeviceProxy,
    enabled: bool,
}

/// cppTango's own `*`-wildcard match (`GroupElement::match_i`): split the
/// pattern on `*` and require each non-empty fragment to appear, in order,
/// as a case-insensitive substring. Not an anchored glob (`"b"` matches
/// `"abc"`) — replicated exactly as cppTango implements it since this is
/// user-facing matching *behavior*, not an internal shape free to diverge.
fn wildcard_match(name: &str, pattern: &str) -> bool {
    let name = name.to_lowercase();
    let mut pos = 0usize;
    for token in pattern.split('*') {
        if token.is_empty() {
            continue;
        }
        let token = token.to_lowercase();
        match name[pos..].find(&token) {
            Some(i) => pos += i + token.len(),
            None => return false,
        }
    }
    true
}

/// Exact (case-insensitive) match if `pattern` has no `*`, wildcard match
/// otherwise — the single rule every name-taking `Group` method applies.
fn name_matches(name: &str, pattern: &str) -> bool {
    if pattern.contains('*') {
        wildcard_match(name, pattern)
    } else {
        name.eq_ignore_ascii_case(pattern)
    }
}

impl Group {
    /// An empty group named `name`. The group name lets a caller retrieve a
    /// sub-group from the hierarchy later via [`Group::get_group`].
    pub fn new(name: impl Into<String>) -> Self {
        Group {
            name: name.into(),
            members: Vec::new(),
        }
    }

    pub fn get_name(&self) -> &str {
        &self.name
    }

    // ---- membership: add ------------------------------------------------

    /// Attach the device named `pattern`, or — if `pattern` contains `*` —
    /// every device whose name matches it ([`Database::find_devices`]).
    /// Already-attached devices (anywhere in the hierarchy) are silently
    /// skipped, matching cppTango's own `add()`.
    ///
    /// Unlike cppTango (whose `GroupDeviceElement` wraps a `DeviceProxy`
    /// that connects lazily on first use), [`DeviceProxy::new`] already
    /// resolves a device name through the Database eagerly — matching how
    /// every other constructor in this crate works (docs/17 decision 3). So
    /// a name that fails to resolve fails `add` itself, rather than being
    /// silently deferred to surface as a surprise on the first real call.
    ///
    /// That eager-fail is what a caller naming one exact device wants: a
    /// typo or an offline device is clearly wrong input. A `*`-wildcard is
    /// different — it can match dozens of devices via [`Database::find_devices`],
    /// and the whole point of a `Group` is tolerating some of them being
    /// unreachable (see [`GroupReply`]: "a failed device never shrinks the
    /// batch"). So a wildcard match that fails to connect is skipped rather
    /// than aborting the whole `add`, and returned here instead — this is
    /// the one place that failure can still surface, since a skipped device
    /// never becomes a member and so never appears in a later `GroupReply`.
    pub async fn add(&mut self, pattern: &str) -> Result<Vec<(String, GroupError)>, GroupError> {
        if pattern.contains('*') {
            let (host, port) = tango_host::tango_host()?;
            let db = Database::from_corbaloc(&host, port)?;
            let names = db.find_devices(pattern).await?;
            let mut skipped = Vec::new();
            for name in names {
                if let Err(e) = self.add_one(&name).await {
                    skipped.push((name, e));
                }
            }
            Ok(skipped)
        } else {
            self.add_one(pattern).await?;
            Ok(Vec::new())
        }
    }

    async fn add_one(&mut self, name: &str) -> Result<(), GroupError> {
        if self.contains(name, true) {
            return Ok(());
        }
        let proxy = DeviceProxy::new(name).await?;
        self.members.push(Member::Device {
            name: name.to_string(),
            enabled: true,
            proxy,
        });
        Ok(())
    }

    /// Attach a pre-built sub-group. Silently ignored if a member with the
    /// same name is already attached anywhere in the hierarchy (cppTango's
    /// own `add(Group*)` behavior) — moving `group` into `self` also rules
    /// out the cycle cppTango's `add` must check for at runtime
    /// (`g->get_group_i(get_name()) == this`): a group cannot be moved into
    /// its own descendant, so no such check is needed here.
    pub fn add_group(&mut self, group: Group) {
        if self.contains(&group.name, true) {
            return;
        }
        self.members.push(Member::Group {
            name: group.name.clone(),
            enabled: true,
            group,
        });
    }

    // ---- membership: remove/query ---------------------------------------

    /// Remove members matching `pattern`: an exact name removes the first
    /// direct match; a `*`-wildcard removes every direct match. If `fwd`,
    /// the same removal is then applied inside every remaining sub-group
    /// too (cppTango's own asymmetry: exact-name removal is "first match
    /// only", wildcard removal is "every match", and both cascade with
    /// `fwd` regardless of which one fired locally).
    pub fn remove(&mut self, pattern: &str, fwd: bool) {
        if pattern.contains('*') {
            self.members.retain(|m| !wildcard_match(m.name(), pattern));
        } else if let Some(idx) = self
            .members
            .iter()
            .position(|m| m.name().eq_ignore_ascii_case(pattern))
        {
            self.members.remove(idx);
        }
        if fwd {
            for m in &mut self.members {
                if let Member::Group { group, .. } = m {
                    group.remove(pattern, fwd);
                }
            }
        }
    }

    pub fn remove_all(&mut self) {
        self.members.clear();
    }

    /// True if `pattern` names a direct member, or (if `fwd`) any member
    /// nested inside a sub-group.
    pub fn contains(&self, pattern: &str, fwd: bool) -> bool {
        self.find(pattern, fwd).is_some()
    }

    /// The device named `device_name`, searched depth-first and always
    /// forwarded into sub-groups (cppTango: "systematically forwarded" —
    /// `get_device` takes no `fwd` parameter at all). Exact match only, no
    /// wildcard — matching cppTango's own `get_device`.
    pub fn get_device(&self, device_name: &str) -> Option<&DeviceProxy> {
        for m in &self.members {
            match m {
                Member::Device { name, proxy, .. } if name.eq_ignore_ascii_case(device_name) => {
                    return Some(proxy);
                }
                Member::Group { group, .. } => {
                    if let Some(dp) = group.get_device(device_name) {
                        return Some(dp);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The `idx`-th device in the hierarchy (depth-first, always forwarded —
    /// same order [`Group::get_device_list`] reports).
    pub fn get_device_by_index(&self, idx: usize) -> Option<&DeviceProxy> {
        self.leaves(true).into_iter().nth(idx).map(|l| l.proxy)
    }

    /// The sub-group named `group_name` — a plain name, or a dotted
    /// fully-qualified one (`"gauges.cell-02.penning"`) to disambiguate
    /// same-named groups at different depths, cppTango's own convention.
    /// Searched depth-first, always forwarded.
    pub fn get_group(&self, group_name: &str) -> Option<&Group> {
        self.find_group(group_name, &self.name)
    }

    fn find_group<'a>(&'a self, group_name: &str, prefix: &str) -> Option<&'a Group> {
        for m in &self.members {
            if let Member::Group { name, group, .. } = m {
                let fqn = format!("{prefix}.{name}");
                if name.eq_ignore_ascii_case(group_name) || fqn.eq_ignore_ascii_case(group_name) {
                    return Some(group);
                }
                if let Some(g) = group.find_group(group_name, &fqn) {
                    return Some(g);
                }
            }
        }
        None
    }

    /// Mutable twin of [`Group::get_group`] — for acting on a nested
    /// sub-group directly (`add`/`remove`/`enable` on just that branch).
    pub fn get_group_mut(&mut self, group_name: &str) -> Option<&mut Group> {
        let prefix = self.name.clone();
        self.find_group_mut(group_name, &prefix)
    }

    fn find_group_mut<'a>(&'a mut self, group_name: &str, prefix: &str) -> Option<&'a mut Group> {
        for m in &mut self.members {
            if let Member::Group { name, group, .. } = m {
                let fqn = format!("{prefix}.{name}");
                if name.eq_ignore_ascii_case(group_name) || fqn.eq_ignore_ascii_case(group_name) {
                    return Some(group);
                }
                let name = name.clone();
                if let Some(g) = group.find_group_mut(group_name, &format!("{prefix}.{name}")) {
                    return Some(g);
                }
            }
        }
        None
    }

    /// Every device name in the hierarchy, depth-first (`fwd` walks into
    /// sub-groups; without it, only this level's direct devices).
    pub fn get_device_list(&self, fwd: bool) -> Vec<String> {
        self.leaves(fwd)
            .into_iter()
            .map(|l| l.device.to_string())
            .collect()
    }

    /// Number of devices in the hierarchy (respectively this level only)
    /// depending on `fwd`.
    pub fn get_size(&self, fwd: bool) -> usize {
        self.leaves(fwd).len()
    }

    // ---- enable/disable ---------------------------------------------------

    /// Depth-first search for the first member matching `pattern` (checked
    /// at this level before any sub-group, matching cppTango's own
    /// `find_i`) — shared by [`Group::contains`], [`Group::enable`],
    /// [`Group::disable`], and [`Group::is_enabled`], all of which are
    /// "cppTango's shared find_i, plus a different one-line thing to do
    /// with the result" in the original.
    fn find(&self, pattern: &str, fwd: bool) -> Option<&Member> {
        if let Some(m) = self
            .members
            .iter()
            .find(|m| name_matches(m.name(), pattern))
        {
            return Some(m);
        }
        if fwd {
            for m in &self.members {
                if let Member::Group { group, .. } = m {
                    if let Some(found) = group.find(pattern, fwd) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    fn find_mut(&mut self, pattern: &str, fwd: bool) -> Option<&mut Member> {
        if let Some(idx) = self
            .members
            .iter()
            .position(|m| name_matches(m.name(), pattern))
        {
            return Some(&mut self.members[idx]);
        }
        if fwd {
            for m in &mut self.members {
                if let Member::Group { group, .. } = m {
                    if let Some(found) = group.find_mut(pattern, fwd) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    /// Enable the first element (device or whole sub-group) matching
    /// `device_name` (may contain `*`). A no-op if nothing matches.
    pub fn enable(&mut self, device_name: &str, fwd: bool) {
        if let Some(m) = self.find_mut(device_name, fwd) {
            m.set_enabled(true);
        }
    }

    /// Disable the first element (device or whole sub-group) matching
    /// `device_name`. A disabled element stays in the hierarchy — it is
    /// simply skipped by fan-out ops ([`GroupReply::is_skipped`]).
    pub fn disable(&mut self, device_name: &str, fwd: bool) {
        if let Some(m) = self.find_mut(device_name, fwd) {
            m.set_enabled(false);
        }
    }

    pub fn is_enabled(&self, device_name: &str, fwd: bool) -> bool {
        self.find(device_name, fwd)
            .map(Member::enabled)
            .unwrap_or(false)
    }

    // ---- fan-out: flatten then one join_all ------------------------------

    /// Every device leaf (respecting `fwd` for sub-group recursion), each
    /// carrying its own enabled flag. The only place tree recursion happens
    /// for any op below — a plain synchronous walk, not an `async fn`, so no
    /// recursive-future boxing is needed the way a directly-recursive async
    /// design would require.
    fn leaves(&self, fwd: bool) -> Vec<Leaf<'_>> {
        let mut out = Vec::new();
        self.push_leaves(fwd, &mut out);
        out
    }

    fn push_leaves<'a>(&'a self, fwd: bool, out: &mut Vec<Leaf<'a>>) {
        for m in &self.members {
            match m {
                Member::Device {
                    name,
                    enabled,
                    proxy,
                } => out.push(Leaf {
                    device: name,
                    proxy,
                    enabled: *enabled,
                }),
                Member::Group { group, .. } => {
                    if fwd {
                        group.push_leaves(fwd, out);
                    }
                }
            }
        }
    }

    /// Ping every device in the hierarchy; `true` iff every one answered.
    /// Matches cppTango's own `Group::ping`, which (unlike every other
    /// fan-out op) does not consult the enabled flag at all — a disabled
    /// device is still pinged.
    pub async fn ping(&self, fwd: bool) -> bool {
        let leaves = self.leaves(fwd);
        let results = join_all(leaves.iter().map(|l| l.proxy.ping())).await;
        results.iter().all(Result::is_ok)
    }

    /// `command_inout(command, argin)` on every enabled device in the
    /// hierarchy — cppTango's `Group::command_inout`. One reply per
    /// participating device, in [`Group::get_device_list`] order; a
    /// disabled device gets [`GroupReply::is_skipped`], never aborting the
    /// batch for the rest.
    pub async fn command_inout(
        &self,
        command: &str,
        argin: TangoAny,
        fwd: bool,
    ) -> Vec<GroupReply<TangoAny>> {
        let leaves = self.leaves(fwd);
        let futures = leaves.iter().map(|l| {
            let argin = argin.clone();
            async move {
                if l.enabled {
                    Some(l.proxy.command_inout(command, argin).await)
                } else {
                    None
                }
            }
        });
        let results = join_all(futures).await;
        zip_replies(leaves, results)
    }

    /// `read_attribute(name)` on every enabled device in the hierarchy —
    /// cppTango's `Group::read_attribute`.
    pub async fn read_attribute(&self, name: &str, fwd: bool) -> Vec<GroupReply<Attribute>> {
        let leaves = self.leaves(fwd);
        let futures = leaves.iter().map(|l| async move {
            if l.enabled {
                Some(l.proxy.read_attribute(name).await)
            } else {
                None
            }
        });
        let results = join_all(futures).await;
        zip_replies(leaves, results)
    }

    /// `write_attribute(value)` on every enabled device in the hierarchy —
    /// cppTango's `Group::write_attribute`. The same `value` (name +
    /// payload) is sent to every device, matching cppTango's own
    /// single-`DeviceAttribute` overload.
    pub async fn write_attribute(&self, value: &Attribute, fwd: bool) -> Vec<GroupReply<()>> {
        let leaves = self.leaves(fwd);
        let futures = leaves.iter().map(|l| async move {
            if l.enabled {
                Some(l.proxy.write_attribute(value).await)
            } else {
                None
            }
        });
        let results = join_all(futures).await;
        zip_replies(leaves, results)
    }
}

fn zip_replies<T>(
    leaves: Vec<Leaf<'_>>,
    results: Vec<Option<Result<T, InvokeError>>>,
) -> Vec<GroupReply<T>> {
    leaves
        .into_iter()
        .zip(results)
        .map(|(l, result)| GroupReply {
            device: l.device.to_string(),
            result,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tango_cdr::ByteOrder;
    use tango_giop::giop::{self, Version};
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

    fn reply_any(request_id: u32, value: &TangoAny) -> Vec<u8> {
        use tango_cdr::Cdr;
        giop::encode_reply(
            Version::V1_0,
            ByteOrder::Little,
            request_id,
            giop::NO_EXCEPTION,
            |w| value.cdr_encode(w),
        )
    }

    fn dummy_device(name: &str, port: u16) -> DeviceProxy {
        DeviceProxy::from_corbaloc_str(&format!("corbaloc:iiop:127.0.0.1:{port}/{name}")).unwrap()
    }

    fn push_device(group: &mut Group, name: &str, port: u16) {
        group.members.push(Member::Device {
            name: name.to_string(),
            enabled: true,
            proxy: dummy_device(name, port),
        });
    }

    // ---- wildcard matching ------------------------------------------------

    #[test]
    fn wildcard_requires_tokens_in_order() {
        assert!(wildcard_match("sys/tg_test/1", "sys/tg_test/*"));
        assert!(wildcard_match("sys/tg_test/1", "*tg_test*"));
        assert!(wildcard_match("sys/tg_test/1", "sys*1"));
        assert!(!wildcard_match("sys/tg_test/1", "sys*99"));
        assert!(!wildcard_match("sys/tg_test/1", "*missing*"));
    }

    #[test]
    fn wildcard_match_is_case_insensitive() {
        assert!(wildcard_match("Sys/Tg_Test/1", "sys/tg_test/*"));
    }

    #[test]
    fn name_matches_falls_back_to_exact_when_no_star() {
        assert!(name_matches("sys/tg_test/1", "SYS/TG_TEST/1"));
        assert!(!name_matches("sys/tg_test/1", "sys/tg_test/2"));
    }

    // ---- tree shape (no I/O) ----------------------------------------------

    #[test]
    fn get_device_list_walks_a_nested_hierarchy_in_order() {
        // Mirrors the Group.h doc example's shape (docs/18): g1 has a
        // device, a sub-group g2 (two devices), another device, a sub-group
        // g3 (a device, a nested sub-group g4 with two devices, another
        // device), then a final device.
        let mut g4 = Group::new("g4");
        push_device(&mut g4, "my/device/08", 1);
        push_device(&mut g4, "my/device/09", 1);

        let mut g3 = Group::new("g3");
        push_device(&mut g3, "my/device/06", 1);
        g3.add_group(g4);
        push_device(&mut g3, "my/device/07", 1);

        let mut g2 = Group::new("g2");
        push_device(&mut g2, "my/device/04", 1);
        push_device(&mut g2, "my/device/05", 1);

        let mut g1 = Group::new("g1");
        push_device(&mut g1, "my/device/01", 1);
        g1.add_group(g2);
        push_device(&mut g1, "my/device/03", 1);
        g1.add_group(g3);
        push_device(&mut g1, "my/device/02", 1);

        assert_eq!(
            g1.get_device_list(true),
            vec![
                "my/device/01",
                "my/device/04",
                "my/device/05",
                "my/device/03",
                "my/device/06",
                "my/device/08",
                "my/device/09",
                "my/device/07",
                "my/device/02",
            ]
        );
        assert_eq!(
            g1.get_device_list(false),
            vec!["my/device/01", "my/device/03", "my/device/02"]
        );
        assert_eq!(g1.get_size(true), 9);
        assert_eq!(g1.get_size(false), 3);
    }

    #[test]
    fn contains_and_get_device_search_the_whole_hierarchy() {
        let mut inner = Group::new("inner");
        push_device(&mut inner, "sys/tg_test/2", 1);

        let mut root = Group::new("root");
        push_device(&mut root, "sys/tg_test/1", 1);
        root.add_group(inner);

        assert!(root.contains("sys/tg_test/1", false));
        assert!(
            !root.contains("sys/tg_test/2", false),
            "not fwd — must not see into the sub-group"
        );
        assert!(root.contains("sys/tg_test/2", true));
        assert!(root.contains("sys/tg_test/*", true));
        assert!(!root.contains("no/such/device", true));

        assert!(root.get_device("sys/tg_test/1").is_some());
        assert!(
            root.get_device("sys/tg_test/2").is_some(),
            "get_device has no fwd flag — always forwarded"
        );
        assert!(root.get_device("no/such/device").is_none());
    }

    #[test]
    fn get_group_resolves_plain_and_dotted_fully_qualified_names() {
        let penning_1 = Group::new("penning");
        let cell_01 = {
            let mut g = Group::new("cell-01");
            g.add_group(penning_1);
            g
        };
        let penning_2 = Group::new("penning");
        let cell_02 = {
            let mut g = Group::new("cell-02");
            g.add_group(penning_2);
            g
        };
        let mut gauges = Group::new("gauges");
        gauges.add_group(cell_01);
        gauges.add_group(cell_02);

        // Plain name resolves the FIRST "penning" found depth-first.
        let first = gauges.get_group("penning").expect("some penning group");
        assert_eq!(first.get_name(), "penning");

        // The fully-qualified name disambiguates the second one.
        let second = gauges
            .get_group("gauges.cell-02.penning")
            .expect("cell-02's penning");
        assert_eq!(second.get_name(), "penning");

        assert!(gauges.get_group("no-such-group").is_none());
    }

    #[test]
    fn enable_disable_affect_the_first_match_only() {
        let mut g = Group::new("g");
        push_device(&mut g, "sys/tg_test/1", 1);
        push_device(&mut g, "sys/tg_test/2", 1);

        assert!(g.is_enabled("sys/tg_test/1", true));
        assert!(g.is_enabled("sys/tg_test/2", true));

        g.disable("sys/tg_test/*", true);
        assert!(
            !g.is_enabled("sys/tg_test/1", true),
            "wildcard hits the first match only"
        );
        assert!(
            g.is_enabled("sys/tg_test/2", true),
            "second match untouched"
        );

        g.enable("sys/tg_test/1", true);
        assert!(g.is_enabled("sys/tg_test/1", true));

        assert!(
            !g.is_enabled("no/such/device", true),
            "unknown device reports not-enabled, not an error"
        );
    }

    #[test]
    fn disabling_a_whole_subgroup_disables_it_as_one_unit() {
        let mut inner = Group::new("inner");
        push_device(&mut inner, "sys/tg_test/1", 1);

        let mut root = Group::new("root");
        root.add_group(inner);

        root.disable("inner", true);
        assert!(!root.is_enabled("inner", false));
    }

    #[test]
    fn remove_local_pattern_removes_every_direct_match_but_only_cascades_with_fwd() {
        let mut inner = Group::new("inner");
        push_device(&mut inner, "sys/tg_test/1", 1);

        let mut root = Group::new("root");
        push_device(&mut root, "sys/tg_test/2", 1);
        push_device(&mut root, "sys/tg_test/3", 1);
        root.add_group(inner);

        // Wildcard: removes every direct match (both /2 and /3), but does
        // not descend into `inner` without fwd.
        root.remove("sys/tg_test/*", false);
        assert_eq!(root.get_device_list(false), Vec::<String>::new());
        assert!(
            root.contains("sys/tg_test/1", true),
            "fwd=false must not touch inner"
        );

        root.remove("sys/tg_test/*", true);
        assert!(!root.contains("sys/tg_test/1", true));
    }

    #[test]
    fn remove_all_empties_the_group() {
        let mut g = Group::new("g");
        push_device(&mut g, "sys/tg_test/1", 1);
        push_device(&mut g, "sys/tg_test/2", 1);
        g.remove_all();
        assert_eq!(g.get_size(true), 0);
    }

    #[test]
    fn add_group_ignores_a_name_already_present_anywhere_in_the_hierarchy() {
        let mut root = Group::new("root");
        root.add_group(Group::new("dup"));
        root.add_group(Group::new("dup"));
        assert_eq!(root.get_group("dup").map(Group::get_name), Some("dup"));
        // Only one was actually kept (the second silently ignored, matching
        // cppTango's own add(Group*)) — get_size counts devices, so assert
        // via the member vec length indirectly through remove:
        root.remove("dup", false);
        assert!(
            root.get_group("dup").is_none(),
            "only one 'dup' existed to remove"
        );
    }

    // ---- fan-out (mocked sockets) ------------------------------------------

    /// cppTango's `Group::ping` ignores the enabled flag entirely (docs/18
    /// gap analysis) — proven here by a *disabled* device on a dead port
    /// still being dialed and still failing the overall result, rather than
    /// being silently skipped the way command/read/write are.
    #[tokio::test]
    async fn ping_is_false_if_any_device_fails_even_when_disabled() {
        let ok_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ok_port = ok_listener.local_addr().unwrap().port();
        let ok_server = tokio::spawn(async move {
            let (mut stream, _) = ok_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "ping");
            stream
                .write_all(&giop::encode_reply(
                    Version::V1_0,
                    ByteOrder::Little,
                    req.request_id,
                    giop::NO_EXCEPTION,
                    |_w| {},
                ))
                .await
                .unwrap();
        });

        // A port nothing is listening on: the connect itself fails.
        let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = dead_listener.local_addr().unwrap().port();
        drop(dead_listener);

        let mut group = Group::new("g");
        push_device(&mut group, "ok/dev/1", ok_port);
        push_device(&mut group, "dead/dev/1", dead_port);
        group.disable("dead/dev/1", true);

        assert!(!group.ping(true).await);

        ok_server.await.unwrap();
    }

    #[tokio::test]
    async fn command_inout_skips_disabled_devices_but_keeps_them_in_the_reply_list() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            assert_eq!(req.operation, "command_inout_4");
            stream
                .write_all(&reply_any(req.request_id, &TangoAny::DevLong(42)))
                .await
                .unwrap();
        });

        let mut group = Group::new("g");
        push_device(&mut group, "enabled/dev/1", port);
        // A bogus port: must never actually be dialed, since it's disabled.
        push_device(&mut group, "disabled/dev/1", 1);
        group.disable("disabled/dev/1", true);

        let replies = group.command_inout("Status", TangoAny::DevVoid, true).await;

        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0].device, "enabled/dev/1");
        assert!(replies[0].is_ok());
        assert!(matches!(
            &replies[0].result,
            Some(Ok(TangoAny::DevLong(42)))
        ));
        assert_eq!(replies[1].device, "disabled/dev/1");
        assert!(replies[1].is_skipped());

        server.await.unwrap();
    }

    #[tokio::test]
    async fn command_inout_reports_a_per_device_failure_without_aborting_the_batch() {
        let ok_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ok_port = ok_listener.local_addr().unwrap().port();
        let ok_server = tokio::spawn(async move {
            let (mut stream, _) = ok_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let req = giop::parse_request(&read_full_message(&mut stream, &mut buf).await).unwrap();
            stream
                .write_all(&reply_any(req.request_id, &TangoAny::DevVoid))
                .await
                .unwrap();
        });

        let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = dead_listener.local_addr().unwrap().port();
        drop(dead_listener);

        let mut group = Group::new("g");
        push_device(&mut group, "dead/dev/1", dead_port);
        push_device(&mut group, "ok/dev/1", ok_port);

        let replies = group.command_inout("Status", TangoAny::DevVoid, true).await;

        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0].device, "dead/dev/1");
        assert!(
            replies[0].is_err(),
            "a failed device must be reported, not panic or abort the batch"
        );
        assert_eq!(replies[1].device, "ok/dev/1");
        assert!(
            replies[1].is_ok(),
            "a sibling failure must not affect this device's own reply"
        );

        ok_server.await.unwrap();
    }
}
