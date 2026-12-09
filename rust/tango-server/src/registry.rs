//! The registry owns neither device state nor sockets. Its handles route typed
//! calls to the worker owning the device, regardless of the incoming binding.

use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle, ThreadId};

use tango_types::canonical::{Attribute, AttributeConfig};
use tango_types::generated::{DevFailed, DevState, TangoAny};

use crate::device::{DeviceConfiguration, DeviceImpl};
use crate::device_class::{CommandSignature, DeviceClassSpec, SerialModel};
use crate::dispatch::{
    builtin_signature, command_not_found, dev_failed, read_batch, write_batch, BatchWriteError,
    DeviceInstance, RuntimeDevice, WriteItem,
};

const MAILBOX_CAPACITY: usize = 32;
type Job = Box<dyn FnOnce(&mut dyn RuntimeDevice) + Send>;

enum Message {
    Call(usize, Job),
    Stop,
}

/// The identity and author state of one instance. The object key is opaque
/// to both the device implementation and the runtime.
pub struct DeviceRegistration<D> {
    name: String,
    object_key: Vec<u8>,
    device: D,
    configuration: DeviceConfiguration,
}

impl<D: DeviceImpl> DeviceRegistration<D> {
    pub fn new(name: impl Into<String>, object_key: impl Into<Vec<u8>>, device: D) -> Self {
        Self {
            name: name.into(),
            object_key: object_key.into(),
            device,
            configuration: DeviceConfiguration::default(),
        }
    }

    #[cfg(feature = "runner")]
    pub(crate) fn configure(&mut self, configuration: DeviceConfiguration) {
        self.configuration = configuration;
    }

    #[cfg(feature = "runner")]
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

/// A cloneable reference to a single device. The calls are synchronous;
/// async drivers must run them off their I/O executor. A full mailbox
/// rejects a call before it can run, rather than queueing unbounded work.
#[derive(Clone)]
pub struct DeviceHandle {
    name: Arc<str>,
    slot: usize,
    worker_id: ThreadId,
    tx: mpsc::SyncSender<Message>,
    commands: Arc<HashMap<String, Option<CommandSignature>>>,
    attribute_names: Arc<[String]>,
    #[cfg(feature = "events")]
    manual_events: Arc<HashMap<String, i32>>,
}

impl DeviceHandle {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn ping(&self) -> Result<(), DevFailed> {
        self.call(|_| Ok(()))
    }

    pub fn state(&self) -> Result<DevState, DevFailed> {
        self.call(|device| device.state())
    }

    pub fn status(&self) -> Result<String, DevFailed> {
        self.call(|device| device.status())
    }

    pub fn command_signature(&self, name: &str) -> Result<Option<CommandSignature>, DevFailed> {
        if let Some(signature) = builtin_signature(name) {
            return Ok(Some(signature));
        }
        self.commands
            .get(name)
            .copied()
            .ok_or_else(|| command_not_found(name))
    }

    pub(crate) fn declared_command_signatures(
        &self,
    ) -> impl Iterator<Item = (&str, CommandSignature)> + '_ {
        self.commands
            .iter()
            .filter_map(|(name, signature)| signature.map(|signature| (name.as_str(), signature)))
    }

    pub(crate) fn attribute_names(&self) -> &[String] {
        &self.attribute_names
    }

    #[cfg(feature = "events")]
    pub(crate) fn manual_change_events(&self, name: &str) -> bool {
        self.manual_events.contains_key(name)
    }

    pub fn command_inout(&self, name: &str, input: TangoAny) -> Result<TangoAny, DevFailed> {
        let name = name.to_owned();
        self.call(move |device| device.command(&name, input))
    }

    pub fn read_attribute(&self, name: &str) -> Result<Attribute, DevFailed> {
        let name = name.to_owned();
        self.call(move |device| {
            device.before_attribute_request()?;
            device.read_attribute(&name)
        })
    }

    pub fn read_attribute_config(&self, name: &str) -> Result<AttributeConfig, DevFailed> {
        let name = name.to_owned();
        self.call(move |device| device.read_attribute_config(&name))
    }

    pub(crate) fn set_attribute_configs(
        &self,
        values: Vec<AttributeConfig>,
    ) -> Result<(), DevFailed> {
        self.call(move |device| device.set_attribute_configs(values))
    }

    #[cfg(feature = "runner")]
    pub(crate) fn restart(&self) -> Result<(), DevFailed> {
        self.call(|device| device.restart())
    }

    #[cfg(feature = "runner")]
    pub(crate) fn with_lease<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut crate::locking::DeviceLock) -> Result<T, DevFailed> + Send + 'static,
    ) -> Result<T, DevFailed> {
        self.call(move |device| call(device.lease()))
    }

    pub fn write_attribute(&self, value: &Attribute) -> Result<(), DevFailed> {
        let value = value.clone();
        self.call(move |device| {
            device.before_attribute_request()?;
            device.write_attribute(&value)
        })
    }

    pub fn write_read_attribute(&self, value: &Attribute) -> Result<Attribute, DevFailed> {
        let value = value.clone();
        self.call(move |device| {
            device.before_attribute_request()?;
            device.write_attribute(&value)?;
            device.read_attribute(&value.name)
        })
    }

    pub(crate) fn read_attributes(
        &self,
        names: Vec<String>,
        per_item: bool,
    ) -> Result<Vec<Attribute>, DevFailed> {
        self.call(move |device| {
            device.before_attribute_request()?;
            read_batch(device, names, per_item)
        })
    }

    pub(crate) fn write_attributes(
        &self,
        writes: Vec<WriteItem>,
        per_item: bool,
    ) -> Result<(), BatchWriteError> {
        self.call(move |device| {
            device.before_attribute_request()?;
            Ok(write_batch(device, writes, per_item))
        })?
    }

    pub(crate) fn write_read_attributes(
        &self,
        writes: Vec<WriteItem>,
        names: Vec<String>,
    ) -> Result<Vec<Attribute>, BatchWriteError> {
        // Both phases run in one mailbox job. A rejected write leaves already
        // successful writes in place, but prevents the read phase.
        self.call(move |device| {
            device.before_attribute_request()?;
            Ok(write_batch(device, writes, true)
                .and_then(|()| read_batch(device, names, true).map_err(Into::into)))
        })?
    }

    fn call<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut dyn RuntimeDevice) -> Result<T, DevFailed> + Send + 'static,
    ) -> Result<T, DevFailed> {
        if thread::current().id() == self.worker_id {
            return Err(dev_failed(
                "API_ReentrantDeviceCall",
                "A device callback cannot synchronously call its own worker",
            ));
        }
        let (reply, result) = mpsc::sync_channel(1);
        let caller = crate::locking::caller();
        let message = Message::Call(
            self.slot,
            Box::new(move |device| {
                let _ = reply.send(crate::locking::as_caller(caller, || run(device)));
            }),
        );
        self.tx.try_send(message).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => dev_failed("API_ServerBusy", "Device mailbox is full"),
            mpsc::TrySendError::Disconnected(_) => worker_stopped(),
        })?;
        result.recv().map_err(|_| worker_stopped())?
    }
}

#[derive(Clone, Default)]
pub struct DeviceRegistry {
    routes: Arc<Routes>,
    #[cfg(feature = "runner")]
    admin_name: Option<Arc<str>>,
    #[cfg(feature = "runner")]
    info: Arc<HashMap<String, tango_types::generated::DevInfo>>,
}

#[derive(Clone, Default)]
struct Routes {
    names: HashMap<String, DeviceHandle>,
    keys: HashMap<Vec<u8>, DeviceHandle>,
}

impl DeviceRegistry {
    pub fn by_name(&self, canonical_name: &str) -> Option<DeviceHandle> {
        self.routes.names.get(canonical_name).cloned()
    }

    pub fn by_object_key(&self, object_key: &[u8]) -> Option<DeviceHandle> {
        self.routes.keys.get(object_key).cloned()
    }

    #[cfg(feature = "runner")]
    pub(crate) fn objects(&self) -> Vec<(&str, &[u8])> {
        let mut objects: Vec<_> = self
            .routes
            .keys
            .iter()
            .map(|(key, device)| (device.name(), key.as_slice()))
            .collect();
        objects.sort_unstable_by_key(|&(name, _)| name);
        objects
    }

    #[cfg(feature = "runner")]
    pub(crate) fn with_admin_name(mut self, name: String) -> Self {
        self.admin_name = Some(Arc::from(name));
        self
    }

    #[cfg(feature = "runner")]
    pub(crate) fn admin_name(&self) -> Option<&str> {
        self.admin_name.as_deref()
    }

    #[cfg(feature = "runner")]
    pub(crate) fn with_info(
        mut self,
        info: HashMap<String, tango_types::generated::DevInfo>,
    ) -> Self {
        self.info = Arc::new(info);
        self
    }

    #[cfg(feature = "runner")]
    pub(crate) fn info(&self, name: &str) -> Option<&tango_types::generated::DevInfo> {
        self.info.get(name)
    }
}

/// Starts and owns the device workers. Build it before exposing any listeners;
/// registry snapshots do not see subsequent registrations.
#[derive(Default)]
pub struct DeviceRuntime {
    registry: DeviceRegistry,
    workers: Vec<Worker>,
}

impl DeviceRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register all instances of one class. For `ByClass`, put every instance
    /// of that class in the same call so they share a serialization group.
    /// A failed batch is never visible to a driver.
    pub fn register_class<D: DeviceImpl + 'static>(
        &mut self,
        class: DeviceClassSpec<D>,
        devices: Vec<DeviceRegistration<D>>,
    ) -> Result<(), DevFailed> {
        let mut names = HashSet::new();
        let mut keys = HashSet::new();
        for entry in &devices {
            if entry.name.is_empty() || entry.name.contains('\0') || entry.object_key.is_empty() {
                return Err(dev_failed(
                    "API_InvalidDeviceIdentity",
                    "Empty name/key or a NUL in the device name",
                ));
            }
            if self.registry.routes.names.contains_key(&entry.name) || !names.insert(&entry.name) {
                return Err(dev_failed(
                    "API_DuplicateDeviceName",
                    format!("Duplicate name {}", entry.name),
                ));
            }
            if self.registry.routes.keys.contains_key(&entry.object_key)
                || !keys.insert(&entry.object_key)
            {
                return Err(dev_failed(
                    "API_DuplicateObjectKey",
                    format!("Duplicate key for {}", entry.name),
                ));
            }
        }
        if devices.is_empty() {
            return Ok(());
        }
        let serial = class.serial_model;
        let commands = Arc::new(
            class
                .commands
                .iter()
                .map(|(name, spec)| (name.clone(), spec.signature))
                .collect::<HashMap<_, _>>(),
        );
        let mut names: Vec<_> = class.attributes.keys().cloned().collect();
        names.sort_unstable();
        let attribute_names: Arc<[String]> = names.into();
        #[cfg(feature = "events")]
        let manual_events: Arc<HashMap<String, i32>> = Arc::new(
            class
                .attributes
                .iter()
                .filter_map(|(name, attr)| attr.manual_event_type().map(|ty| (name.clone(), ty)))
                .collect(),
        );
        let class = Arc::new(class);
        let groups = match serial {
            SerialModel::ByDevice => devices.into_iter().map(|entry| vec![entry]).collect(),
            SerialModel::ByClass => vec![devices],
        };
        let mut pending = Vec::new();
        for group in groups {
            let (routes, instances): (Vec<_>, Vec<_>) = group
                .into_iter()
                .map(|entry| {
                    #[cfg(feature = "events")]
                    let publisher =
                        entry.configuration.events.as_ref().map(|sender| {
                            sender.for_device(entry.name.clone(), manual_events.clone())
                        });
                    (
                        (entry.name, entry.object_key),
                        DeviceInstance::new(
                            class.clone(),
                            entry.device,
                            entry.configuration,
                            #[cfg(feature = "events")]
                            publisher,
                        ),
                    )
                })
                .unzip();
            let worker = Worker::start(instances)?;
            pending.push((routes, worker));
        }
        let live = Arc::make_mut(&mut self.registry.routes);
        for (routes, worker) in pending {
            let worker_id = worker.thread_id();
            for (slot, (name, key)) in routes.into_iter().enumerate() {
                let handle = DeviceHandle {
                    name: Arc::from(name.as_str()),
                    slot,
                    worker_id,
                    tx: worker.tx.clone(),
                    commands: commands.clone(),
                    attribute_names: attribute_names.clone(),
                    #[cfg(feature = "events")]
                    manual_events: manual_events.clone(),
                };
                live.names.insert(name, handle.clone());
                live.keys.insert(key, handle);
            }
            self.workers.push(worker);
        }
        Ok(())
    }

    pub fn registry(&self) -> DeviceRegistry {
        self.registry.clone()
    }

    /// Stop the workers and run each initialized device's cleanup hook.
    /// Quiesce listeners before calling this. The first cleanup error is
    /// reported after attempting every worker's cleanup.
    pub fn shutdown(mut self) -> Result<(), DevFailed> {
        let mut first_error = None;
        for mut worker in self.workers.drain(..).rev() {
            if let Err(fault) = worker.stop() {
                first_error.get_or_insert(fault);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

struct Worker {
    tx: mpsc::SyncSender<Message>,
    join: Option<JoinHandle<Result<(), DevFailed>>>,
}

impl Worker {
    fn start<D: DeviceImpl + 'static>(
        mut devices: Vec<DeviceInstance<D>>,
    ) -> Result<Self, DevFailed> {
        let (tx, rx) = mpsc::sync_channel(MAILBOX_CAPACITY);
        let (ready, init) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("tango-device".into())
            .spawn(move || {
                for slot in 0..devices.len() {
                    if let Err(fault) = devices[slot].init() {
                        let _ = cleanup(&mut devices[..slot]);
                        let _ = ready.send(Err(fault));
                        return Ok(());
                    }
                }
                if ready.send(Ok(())).is_ok() {
                    while let Ok(Message::Call(slot, job)) = rx.recv() {
                        job(&mut devices[slot]);
                    }
                }
                // Drop the receiver before cleanup so new calls fail immediately.
                drop(rx);
                cleanup(&mut devices)
            })
            .map_err(|err| dev_failed("API_CannotStartDevice", err.to_string()))?;
        let worker = Self {
            tx,
            join: Some(join),
        };
        init.recv().map_err(|_| worker_stopped())??;
        Ok(worker)
    }

    fn thread_id(&self) -> ThreadId {
        self.join
            .as_ref()
            .expect("registered worker has a thread")
            .thread()
            .id()
    }

    fn stop(&mut self) -> Result<(), DevFailed> {
        let Some(join) = self.join.take() else {
            return Ok(());
        };
        let _ = self.tx.send(Message::Stop);
        join.join().map_err(|_| worker_stopped())?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn cleanup<D: RuntimeDevice>(initialized: &mut [D]) -> Result<(), DevFailed> {
    let mut first_error = None;
    for device in initialized.iter_mut().rev() {
        if let Err(fault) = device.delete() {
            first_error.get_or_insert(fault);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn worker_stopped() -> DevFailed {
    dev_failed(
        "API_DeviceNotAvailable",
        "Device worker is no longer available",
    )
}
