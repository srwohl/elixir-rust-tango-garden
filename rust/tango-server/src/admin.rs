//! Minimal `dserver` object for Database publication and legacy event rendezvous.

use tango_types::generated::{DevFailed, DevVarLongStringArray, TangoAny};

use crate::device::DeviceImpl;
use crate::device_class::{CommandSignature, CommandSpec, DeviceClassSpec};
use crate::dispatch::dev_failed;
#[cfg(feature = "events")]
use crate::polling::Subscriptions;
use crate::registry::{DeviceHandle, DeviceRegistration, DeviceRegistry, DeviceRuntime};

struct Admin(Vec<String>);

impl DeviceImpl for Admin {
    fn dev_status(&mut self) -> Result<String, DevFailed> {
        Ok("The device server is ON".into())
    }
}

pub(crate) fn register(
    runtime: &mut DeviceRuntime,
    name: &str,
    #[cfg(feature = "events")] subscriptions: Option<Subscriptions>,
) -> Result<(), DevFailed> {
    let registry = runtime.registry();
    let devices = registry
        .objects()
        .into_iter()
        .map(|(device, _)| device.to_owned())
        .collect();
    let query = CommandSpec::new(|d: &mut Admin, _| Ok(TangoAny::DevVarStringArray(d.0.clone())))
        .with_signature(CommandSignature {
            in_type: 0,
            out_type: 16,
        });
    let poll_status = CommandSpec::new(|_: &mut Admin, _| Ok(TangoAny::DevVarStringArray(vec![])))
        .with_signature(CommandSignature {
            in_type: 8,
            out_type: 16,
        });
    let hosted = registry.clone();
    let restart =
        CommandSpec::typed(move |_: &mut Admin, name: String| target(&hosted, &name)?.restart());
    let hosted = registry.clone();
    let lock = CommandSpec::typed(move |_: &mut Admin, args: DevVarLongStringArray| {
        let (name, seconds) = lock_args(&args)?;
        target(&hosted, name)?.with_lease(move |lease| lease.lock(seconds))
    });
    let hosted = registry.clone();
    let unlock = CommandSpec::typed(move |_: &mut Admin, args: DevVarLongStringArray| {
        let (name, force) = lock_args(&args)?;
        if !matches!(force, 0 | 1) {
            return Err(dev_failed(
                "API_MethodArgument",
                "Invalid unlock force flag",
            ));
        }
        target(&hosted, name)?.with_lease(move |lease| lease.unlock(force == 1))
    });
    let hosted = registry.clone();
    let lock_status = CommandSpec::typed(move |_: &mut Admin, name: String| {
        target(&hosted, &name)?.with_lease(move |lease| Ok(lease.status(&name)))
    });
    let hosted = registry.clone();
    let renew = CommandSpec::typed(move |_: &mut Admin, names: Vec<String>| {
        for name in names {
            target(&hosted, &name)?.with_lease(|lease| lease.renew())?;
        }
        Ok(())
    });
    let class = DeviceClassSpec::new()
        .command("QueryDevice", query)
        .command("DevRestart", restart)
        .command("LockDevice", lock)
        .command("UnLockDevice", unlock)
        .command("DevLockStatus", lock_status)
        .command("ReLockDevices", renew)
        .command("DevPollStatus", poll_status);
    #[cfg(feature = "events")]
    let class = if let Some(subscriptions) = subscriptions {
        class.command(
            "ZmqEventSubscriptionChange",
            CommandSpec::new(move |_: &mut Admin, input| {
                let TangoAny::DevVarStringArray(args) = input else {
                    return Err(dev_failed("API_WrongEventData", "Expected a string array"));
                };
                subscriptions
                    .change(&registry, &args)
                    .map(TangoAny::DevVarLongStringArray)
            })
            .with_signature(CommandSignature {
                in_type: 16,
                out_type: 17,
            }),
        )
    } else {
        class
    };
    runtime.register_class(
        class,
        vec![DeviceRegistration::new(
            name,
            name.as_bytes(),
            Admin(devices),
        )],
    )
}

fn target(registry: &DeviceRegistry, name: &str) -> Result<DeviceHandle, DevFailed> {
    registry
        .by_name(&name.to_ascii_lowercase())
        .ok_or_else(|| dev_failed("API_DeviceNotFound", format!("Device {name} is not hosted")))
}

fn lock_args(args: &DevVarLongStringArray) -> Result<(&str, i32), DevFailed> {
    let ([name], [value]) = (args.svalue.as_slice(), args.lvalue.as_slice()) else {
        return Err(dev_failed(
            "API_MethodArgument",
            "Expected one device name and one integer",
        ));
    };
    Ok((name, *value))
}
