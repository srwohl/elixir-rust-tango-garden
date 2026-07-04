//! The query leg: not a queue at all. A GraphQL query (or REST read, or
//! dashboard poll) asking "what is this attribute's value right now" should
//! be answered from the last event that flowed through the pump — zero
//! device traffic, zero subscription churn — rather than a `read_attribute`
//! round trip per query. The pump updates this map once per batch under one
//! short write lock; readers take a read lock and clone an `Arc`.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use tango_client::Event;

/// Case-insensitive `(device, attribute)` key — Tango names compare
/// case-insensitively everywhere else in this stack too.
fn key(device: &str, attr: &str) -> (String, String) {
    (device.to_ascii_lowercase(), attr.to_ascii_lowercase())
}

type ValueMap = HashMap<(String, String), Arc<Event>>;

/// The most recent event per subscribed attribute, error events included —
/// "this attribute is currently erroring" is exactly what a current-value
/// query should see, the same way cppTango's `DeviceAttribute` carries a
/// fault. Clones share the same map.
#[derive(Clone, Default)]
pub struct LastValues {
    inner: Arc<RwLock<ValueMap>>,
}

impl LastValues {
    /// The last event pumped for `device`/`attr`, if any has arrived yet.
    pub fn get(&self, device: &str, attr: &str) -> Option<Arc<Event>> {
        self.inner.read().unwrap().get(&key(device, attr)).cloned()
    }

    /// Every attribute's latest event — the "whole screen at once" read a
    /// dashboard or GraphQL list query wants.
    pub fn all(&self) -> Vec<Arc<Event>> {
        self.inner.read().unwrap().values().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.inner.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.read().unwrap().is_empty()
    }

    /// One write lock per pump batch, not per event.
    pub(crate) fn update(&self, batch: &[Arc<Event>]) {
        let mut map = self.inner.write().unwrap();
        for ev in batch {
            map.insert(key(&ev.device, &ev.attr_name), Arc::clone(ev));
        }
    }
}
