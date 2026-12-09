//! Subscription-driven change sampling for the loopback runner. Not a polling cache.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tango_types::canonical::{project_AttributeValue_5, Attribute};
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttributeDim, AttributeValue_5, DevFailed, DevVarLongStringArray,
};
use tango_zmq_events::supplier::{Rendezvous, Supplier};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{interval, MissedTickBehavior};

use crate::attribute::PushScalar;
use crate::dispatch::dev_failed;
use crate::registry::{DeviceHandle, DeviceRegistry};

const PERIOD: Duration = Duration::from_secs(1);
type Topic = (String, String);

type ManualEvent = (String, AttributeValue_5);

#[derive(Clone)]
pub(crate) struct ManualPublisher(mpsc::Sender<ManualEvent>);

impl ManualPublisher {
    pub(crate) fn for_device(
        &self,
        device: String,
        allowed: Arc<HashMap<String, i32>>,
    ) -> EventPublisher {
        EventPublisher {
            device,
            allowed,
            publisher: self.clone(),
        }
    }
}

/// The name and scalar type of a manually published change attribute.
/// Declare this once and reuse it for registration and for binding a publisher.
#[derive(Clone, Copy)]
pub struct ChangeEvent<T> {
    name: &'static str,
    value: PhantomData<fn() -> T>,
}

impl<T: PushScalar> ChangeEvent<T> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            value: PhantomData,
        }
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }
}

/// Owned handle to one device's change attribute, usable by a background producer.
#[derive(Clone)]
pub struct ChangePublisher<T> {
    device: String,
    event: ChangeEvent<T>,
    publisher: ManualPublisher,
}

impl<T: PushScalar> ChangePublisher<T> {
    /// The registered attribute name, useful for diagnostics.
    pub fn name(&self) -> &'static str {
        self.event.name()
    }

    /// Enqueue one measurement for best-effort delivery. Does not read the
    /// attribute, change the setpoint, or wait for network I/O.
    pub fn push(&self, value: T) -> Result<(), DevFailed> {
        self.publisher.push(&self.device, self.event.name(), value)
    }
}

/// Enqueue explicit change events without a polling read or a network wait.
#[derive(Clone)]
pub struct EventPublisher {
    device: String,
    allowed: Arc<HashMap<String, i32>>,
    publisher: ManualPublisher,
}

impl EventPublisher {
    /// Publish a scalar `DevLong` (`i32`) or `DevDouble` (`f64`) measurement.
    /// This does not mutate the attribute or its setpoint. Delivery is best-effort.
    pub fn push_change<T: PushScalar>(&self, name: &str, value: T) -> Result<(), DevFailed> {
        self.validate::<T>(name)?;
        self.publisher.push(&self.device, name, value)
    }

    /// Convenience wrapper for `DevLong` callers.
    pub fn push_change_long(&self, name: &str, value: i32) -> Result<(), DevFailed> {
        self.push_change(name, value)
    }

    pub(crate) fn bind<T: PushScalar>(
        &self,
        event: ChangeEvent<T>,
    ) -> Result<ChangePublisher<T>, DevFailed> {
        self.validate::<T>(event.name())?;
        Ok(ChangePublisher {
            device: self.device.clone(),
            event,
            publisher: self.publisher.clone(),
        })
    }

    fn validate<T: PushScalar>(&self, name: &str) -> Result<(), DevFailed> {
        if self.allowed.get(name) != Some(&T::CODE) {
            return Err(dev_failed(
                "API_WrongEventData",
                format!(
                    "Attribute {name} has not opted into manual change events as {}",
                    T::NAME
                ),
            ));
        }
        Ok(())
    }
}

impl ManualPublisher {
    fn push<T: PushScalar>(&self, device: &str, name: &str, value: T) -> Result<(), DevFailed> {
        let event = AttributeValue_5 {
            name: name.into(),
            value: T::into_union(vec![value]),
            quality: AttrQuality::ATTR_VALID,
            time: crate::attribute::time_val(name, SystemTime::now())?,
            r_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
            err_list: vec![],
            data_format: AttrDataFormat::SCALAR,
            data_type: T::CODE,
        };
        self.0
            .try_send((device.into(), event))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    dev_failed("API_ServerBusy", "Event queue is full")
                }
                mpsc::error::TrySendError::Closed(_) => {
                    dev_failed("API_EventSupplierNotAvailable", "Event service has stopped")
                }
            })
    }
}

struct Watch {
    device: DeviceHandle,
    baseline: Attribute,
    first_poll: Instant,
}

/// The admin worker can register topics without owning the PUB sockets.
#[derive(Clone)]
pub(crate) struct Subscriptions {
    rendezvous: Rendezvous,
    watches: Arc<Mutex<HashMap<Topic, Watch>>>,
}

impl Subscriptions {
    pub(crate) fn change(
        &self,
        registry: &DeviceRegistry,
        args: &[String],
    ) -> Result<DevVarLongStringArray, DevFailed> {
        if matches!(args, [probe] if probe.eq_ignore_ascii_case("info")) {
            return Ok(self.rendezvous.info());
        }
        let [device, attribute, action, event, ..] = args else {
            return Err(dev_failed(
                "API_WrongEventData",
                "Expected [device, attribute, action, event_type, ...]",
            ));
        };
        if !action.eq_ignore_ascii_case("subscribe")
            || !(event.eq_ignore_ascii_case("change") || event.eq_ignore_ascii_case("idl5_change"))
        {
            return Err(dev_failed(
                "API_WrongEventData",
                "Only change event subscriptions are supported",
            ));
        }
        let handle = registry
            .by_name(device)
            .or_else(|| {
                let (name, _) = registry
                    .objects()
                    .into_iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(device))?;
                registry.by_name(name)
            })
            .ok_or_else(|| {
                dev_failed("API_DeviceNotFound", format!("Device {device} not hosted"))
            })?;
        let attribute = handle
            .attribute_names()
            .iter()
            .find(|name| name.eq_ignore_ascii_case(attribute))
            .ok_or_else(|| {
                dev_failed(
                    "API_AttrNotFound",
                    format!("Attribute {attribute} not found"),
                )
            })?;
        let topic = (handle.name().to_owned(), attribute.clone());
        if handle.manual_change_events(attribute) {
            return Ok(self.rendezvous.subscription(&topic.0, &topic.1, event));
        }
        let is_new = !self.watches.lock().unwrap().contains_key(&topic);
        if is_new {
            // Capture the baseline before replying so an immediate client write
            // is not mistaken for the initial value. Only the admin worker adds watches.
            let baseline = handle.read_attribute(attribute)?;
            self.watches.lock().unwrap().insert(
                topic.clone(),
                Watch {
                    device: handle,
                    baseline,
                    // Give clients time to install their asynchronous SUB filter.
                    first_poll: Instant::now() + PERIOD,
                },
            );
        }
        Ok(self.rendezvous.subscription(&topic.0, &topic.1, event))
    }

    fn targets(&self) -> Vec<(Topic, DeviceHandle)> {
        let now = Instant::now();
        self.watches
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, watch)| now >= watch.first_poll)
            .map(|(topic, watch)| (topic.clone(), watch.device.clone()))
            .collect()
    }

    fn record(&self, topic: &Topic, sample: &Attribute) -> bool {
        let mut watches = self.watches.lock().unwrap();
        let baseline = &mut watches
            .get_mut(topic)
            .expect("watches are never removed")
            .baseline;
        if sample.value == baseline.value && sample.quality == baseline.quality {
            return false;
        }
        *baseline = sample.clone();
        true
    }
}

pub(crate) struct Events {
    supplier: Supplier,
    subscriptions: Subscriptions,
    publisher: ManualPublisher,
    manual: mpsc::Receiver<ManualEvent>,
}

impl Events {
    pub(crate) async fn bind(database_host: &str, server_id: &str) -> io::Result<Self> {
        let supplier = Supplier::bind(database_host, server_id).await?;
        let (sender, manual) = mpsc::channel(64);
        Ok(Self {
            publisher: ManualPublisher(sender),
            manual,
            subscriptions: Subscriptions {
                rendezvous: supplier.rendezvous(),
                watches: Arc::default(),
            },
            supplier,
        })
    }

    pub(crate) fn subscriptions(&self) -> Subscriptions {
        self.subscriptions.clone()
    }

    pub(crate) fn publisher(&self) -> ManualPublisher {
        self.publisher.clone()
    }

    pub(crate) async fn run(mut self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut ticks = interval(PERIOD);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut sweep = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                Some(result) = sweep.join_next() => match result {
                    Ok(samples) => self.publish(samples).await,
                    Err(error) => eprintln!("Change event polling task: {error}"),
                },
                _ = ticks.tick() => {
                    if let Err(error) = self.supplier.heartbeat().await {
                        eprintln!("ZeroMQ heartbeat: {error}");
                    }
                    if sweep.is_empty() {
                        let targets = self.subscriptions.targets();
                        if !targets.is_empty() {
                            // One sweep at a time; a slow callback cannot queue more sweeps
                            // or block heartbeats on the Tokio executor.
                            sweep.spawn_blocking(move || {
                                targets.into_iter().filter_map(|(topic, device)| {
                                    let value = device.read_attribute(&topic.1).ok()?;
                                    Some((topic, value))
                                }).collect()
                            });
                        }
                    }
                },
                Some((device, value)) = self.manual.recv() => {
                    if let Err(error) = self.supplier.publish(&device, &value.name, "change", &value).await {
                        eprintln!("ZeroMQ manual change event {device}/{}: {error}", value.name);
                    }
                }
            }
        }
        sweep.shutdown().await;
    }

    async fn publish(&mut self, samples: Vec<(Topic, Attribute)>) {
        for (topic, sample) in samples {
            if !self.subscriptions.record(&topic, &sample) {
                continue;
            }
            let (device, attribute) = topic;
            match project_AttributeValue_5(&sample) {
                Ok(value) => {
                    if let Err(error) = self
                        .supplier
                        .publish(&device, &attribute, "change", &value)
                        .await
                    {
                        eprintln!("ZeroMQ change event {device}/{attribute}: {error}");
                    }
                }
                Err(error) => eprintln!("Project change event {device}/{attribute}: {error:?}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attribute::{LongAttribute, TypedAttribute};
    use crate::device::{DeviceContext, DeviceImpl, DeviceProperties};
    use crate::device_class::DeviceClassSpec;
    use crate::registry::{DeviceRegistration, DeviceRuntime};
    use tango_types::generated::{AttrQuality, AttrValUnion, TangoAny};

    const DEVICE: &str = "sys/test/1";
    const ADMIN: &str = "dserver/test/1";

    struct Counter(i32);
    impl DeviceImpl for Counter {}

    #[test]
    fn publisher_validates_the_declared_type_before_enqueuing() {
        let (sender, mut received) = mpsc::channel(1);
        let publisher = ManualPublisher(sender).for_device(
            DEVICE.into(),
            Arc::new(HashMap::from([("voltage".into(), 5), ("count".into(), 3)])),
        );
        assert!(publisher.push_change("voltage", 2_i32).is_err());
        assert!(publisher.push_change("unknown", 2.5_f64).is_err());
        publisher.push_change("voltage", 2.5_f64).unwrap();
        assert!(publisher.push_change_long("count", 2).is_err());
        let (device, sample) = received.try_recv().unwrap();
        assert_eq!(device, DEVICE);
        assert_eq!(sample.data_type, 5);
        assert_eq!(sample.value, AttrValUnion::ATT_DOUBLE(vec![2.5]));
        publisher.push_change_long("count", 2).unwrap();
        assert_eq!(
            received.try_recv().unwrap().1.value,
            AttrValUnion::ATT_LONG(vec![2])
        );
    }

    #[test]
    fn direct_push_checks_registration_when_events_are_enabled() {
        let properties = DeviceProperties::default();
        DeviceContext::without_events(&properties)
            .push_change_event("count", 1_i32)
            .unwrap();

        let (sender, mut received) = mpsc::channel(1);
        let publisher = ManualPublisher(sender).for_device(
            DEVICE.into(),
            Arc::new(HashMap::from([("count".into(), 3)])),
        );
        let ctx = DeviceContext {
            properties: &properties,
            events: Some(&publisher),
        };
        for (name, value) in [("count", 2.5), ("missing", 2.5)] {
            let error = ctx.push_change_event(name, value).unwrap_err();
            assert_eq!(error.errors[0].reason, "API_WrongEventData");
        }
        ctx.push_change_event("count", 42_i32).unwrap();
        let (device, sample) = received.try_recv().unwrap();
        assert_eq!(device, DEVICE);
        assert_eq!(sample.name, "count");
        assert_eq!(sample.value, AttrValUnion::ATT_LONG(vec![42]));
    }

    #[test]
    fn bound_publisher_validates_once_and_pushes_from_a_background_thread() {
        const VOLTAGE: ChangeEvent<f64> = ChangeEvent::new("voltage");
        let (sender, mut received) = mpsc::channel(1);
        let publisher = ManualPublisher(sender).for_device(
            DEVICE.into(),
            Arc::new(HashMap::from([("voltage".into(), 5)])),
        );
        assert!(publisher
            .bind(ChangeEvent::<i32>::new(VOLTAGE.name()))
            .is_err());
        assert!(publisher.bind(ChangeEvent::<f64>::new("unknown")).is_err());

        let bound = publisher.bind(VOLTAGE).unwrap();
        drop(publisher);
        let bound = std::thread::spawn(move || {
            bound.push(2.5).unwrap();
            bound
        })
        .join()
        .unwrap();
        assert_eq!(
            bound.push(9.0).unwrap_err().errors[0].reason,
            "API_ServerBusy"
        );
        let (device, sample) = received.try_recv().unwrap();
        assert_eq!(device, DEVICE);
        assert_eq!(sample.name, VOLTAGE.name());
        assert_eq!(sample.value, AttrValUnion::ATT_DOUBLE(vec![2.5]));
        drop(received);
        assert_eq!(
            bound.push(9.0).unwrap_err().errors[0].reason,
            "API_EventSupplierNotAvailable"
        );
    }

    #[tokio::test]
    async fn admin_validates_topics_and_renewal_preserves_the_change_baseline() {
        let events = Events::bind("127.0.0.1:10000", "test/1").await.unwrap();
        let subscriptions = events.subscriptions();
        tokio::task::spawn_blocking(move || {
            let mut runtime = DeviceRuntime::new();
            runtime
                .register_class(
                    DeviceClassSpec::new()
                        .scalar_long_attribute(
                            "count",
                            LongAttribute::from_value(|d: &mut Counter| d.0)
                                .with_setter(|d, value| d.0 = value),
                        )
                        .change_attribute(
                            ChangeEvent::<f64>::new("voltage"),
                            TypedAttribute::scalar(|_| panic!("manual subscribe must not read")),
                        ),
                    vec![DeviceRegistration::new(
                        DEVICE,
                        DEVICE.as_bytes(),
                        Counter(1),
                    )],
                )
                .unwrap();
            crate::admin::register(&mut runtime, ADMIN, Some(subscriptions.clone())).unwrap();
            let registry = runtime.registry();
            let admin = registry.by_name(ADMIN).unwrap();
            let event_cmd = |args: &[&str]| {
                admin.command_inout(
                    "ZmqEventSubscriptionChange",
                    TangoAny::DevVarStringArray(args.iter().map(|arg| (*arg).into()).collect()),
                )
            };
            let TangoAny::DevVarLongStringArray(info) = event_cmd(&["info"]).unwrap() else {
                panic!("expected a rendezvous");
            };
            assert_eq!(info.lvalue, [1000]);
            for (args, reason) in [
                (
                    ["sys/test/2", "count", "subscribe", "change"],
                    "API_DeviceNotFound",
                ),
                (
                    [DEVICE, "missing", "subscribe", "change"],
                    "API_AttrNotFound",
                ),
                (
                    [DEVICE, "count", "subscribe", "periodic"],
                    "API_WrongEventData",
                ),
            ] {
                assert_eq!(event_cmd(&args).unwrap_err().errors[0].reason, reason);
            }
            event_cmd(&[DEVICE, "voltage", "subscribe", "change"]).unwrap();
            event_cmd(&[DEVICE, "voltage", "subscribe", "idl5_change"]).unwrap();
            assert!(subscriptions.watches.lock().unwrap().is_empty());

            let reply = event_cmd(&["SYS/TEST/1", "COUNT", "subscribe", "change", "1000"]).unwrap();
            let TangoAny::DevVarLongStringArray(reply) = reply else {
                panic!("expected a rendezvous");
            };
            assert_eq!(
                reply.svalue[2],
                "tango://127.0.0.1:10000/sys/test/1/count.idl5_change"
            );

            let device = registry.by_name(DEVICE).unwrap();
            let mut value = device.read_attribute("count").unwrap();
            value.value = AttrValUnion::ATT_LONG(vec![42]);
            device.write_attribute(&value).unwrap();
            event_cmd(&[DEVICE, "count", "subscribe", "idl5_change"]).unwrap();
            assert_eq!(subscriptions.watches.lock().unwrap().len(), 1);

            let topic = (DEVICE.to_owned(), "count".to_owned());
            let mut sample = device.read_attribute("count").unwrap();
            assert!(subscriptions.record(&topic, &sample));
            sample.time.tv_sec = 0;
            assert!(!subscriptions.record(&topic, &sample));
            sample.quality = AttrQuality::ATTR_WARNING;
            assert!(subscriptions.record(&topic, &sample));
            assert!(!subscriptions.record(&topic, &sample));
            runtime.shutdown().unwrap();
        })
        .await
        .unwrap();
    }
}
