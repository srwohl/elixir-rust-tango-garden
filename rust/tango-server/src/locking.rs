//! Cooperative Tango leases. The client identity fields are not authentication.

use std::cell::RefCell;
use std::net::SocketAddr;
#[cfg(feature = "runner")]
use std::time::Duration;
use std::time::Instant;

#[cfg(feature = "runner")]
use tango_types::generated::DevVarLongStringArray;
use tango_types::generated::{ClntIdent, DevFailed};

use crate::dispatch::dev_failed;

#[derive(Clone, Debug)]
pub(crate) struct Caller {
    peer: SocketAddr,
    identity: ClntIdent,
}

impl Caller {
    pub(crate) fn new(peer: SocketAddr, identity: ClntIdent) -> Self {
        Self { peer, identity }
    }

    fn identity_parts(&self) -> (u32, [u64; 2], &str) {
        match &self.identity {
            ClntIdent::CPP(pid) => (*pid, [0; 2], ""),
            ClntIdent::CPP_6(v) => (v.cpp_clnt, [0; 2], ""),
            ClntIdent::JAVA(v) => (0, v.uuid, &v.MainClass),
            ClntIdent::JAVA_6(v) => (0, v.java_clnt.uuid, &v.java_clnt.MainClass),
        }
    }

    fn owns(&self, other: &Self) -> bool {
        let (pid, uuid, _) = self.identity_parts();
        let (other_pid, other_uuid, _) = other.identity_parts();
        self.peer.ip() == other.peer.ip() && pid == other_pid && uuid == other_uuid
    }
}

thread_local! { static CALLER: RefCell<Option<Caller>> = const { RefCell::new(None) }; }

pub(crate) fn caller() -> Option<Caller> {
    CALLER.with(|slot| slot.borrow().clone())
}

pub(crate) fn as_caller<T>(caller: Option<Caller>, call: impl FnOnce() -> T) -> T {
    struct Restore(Option<Caller>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CALLER.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _restore = Restore(CALLER.with(|slot| slot.replace(caller)));
    call()
}

#[derive(Default)]
pub(crate) struct DeviceLock(Option<Lease>);

struct Lease {
    owner: Caller,
    #[cfg(feature = "runner")]
    validity: Duration,
    expires: Instant,
    #[cfg(feature = "runner")]
    count: i32,
}

impl DeviceLock {
    fn live(&mut self) -> Option<&mut Lease> {
        if self
            .0
            .as_ref()
            .is_some_and(|lease| Instant::now() >= lease.expires)
        {
            self.0 = None;
        }
        self.0.as_mut()
    }

    pub(crate) fn check(&mut self) -> Result<(), DevFailed> {
        if let Some(lease) = self.live() {
            if !caller().is_some_and(|candidate| lease.owner.owns(&candidate)) {
                return Err(dev_failed(
                    "API_DeviceLocked",
                    "Device is locked by another client",
                ));
            }
        }
        Ok(())
    }

    #[cfg(feature = "runner")]
    pub(crate) fn lock(&mut self, seconds: i32) -> Result<(), DevFailed> {
        if seconds <= 0 {
            return Err(dev_failed(
                "API_MethodArgument",
                "Lock validity must be positive",
            ));
        }
        let owner = caller()
            .filter(|v| {
                let (pid, uuid, _) = v.identity_parts();
                pid != 0 || uuid != [0; 2]
            })
            .ok_or_else(|| {
                dev_failed(
                    "API_CantIdentifyClient",
                    "LockDevice requires a GIOP client identity",
                )
            })?;
        self.check()?;
        let validity = Duration::from_secs(seconds as u64);
        let expires = Instant::now() + validity;
        if let Some(lease) = self.live() {
            lease.count = lease
                .count
                .checked_add(1)
                .ok_or_else(|| dev_failed("API_MethodArgument", "Lock count overflow"))?;
            lease.validity = validity;
            lease.expires = expires;
        } else {
            self.0 = Some(Lease {
                owner,
                validity,
                expires,
                count: 1,
            });
        }
        Ok(())
    }

    #[cfg(feature = "runner")]
    pub(crate) fn renew(&mut self) -> Result<(), DevFailed> {
        self.check()?;
        let lease = self
            .live()
            .ok_or_else(|| dev_failed("API_DeviceNotLocked", "No lock to renew"))?;
        lease.expires = Instant::now() + lease.validity;
        Ok(())
    }

    #[cfg(feature = "runner")]
    pub(crate) fn unlock(&mut self, force: bool) -> Result<i32, DevFailed> {
        // Force is explicit, like the standard admin command. Require a modern caller.
        if force && caller().is_none() {
            return Err(dev_failed(
                "API_CantIdentifyClient",
                "UnLockDevice requires a GIOP client identity",
            ));
        }
        if !force {
            self.check()?;
        }
        let Some(lease) = self.live() else {
            return Ok(0);
        };
        if force || lease.count == 1 {
            self.0 = None;
            Ok(0)
        } else {
            lease.count -= 1;
            Ok(lease.count)
        }
    }

    #[cfg(feature = "runner")]
    pub(crate) fn status(&mut self, name: &str) -> DevVarLongStringArray {
        let Some(lease) = self.live() else {
            return DevVarLongStringArray {
                lvalue: vec![0; 6],
                svalue: vec![
                    format!("Device {name} is not locked"),
                    String::new(),
                    String::new(),
                ],
            };
        };
        let (pid, uuid, class) = lease.owner.identity_parts();
        DevVarLongStringArray {
            lvalue: vec![
                1,
                pid as i32,
                (uuid[0] >> 32) as i32,
                uuid[0] as i32,
                (uuid[1] >> 32) as i32,
                uuid[1] as i32,
            ],
            svalue: vec![
                format!("Device {name} is locked"),
                format!("giop:tcp:{}", lease.owner.peer),
                class.into(),
            ],
        }
    }
}

#[cfg(all(test, feature = "runner"))]
mod tests {
    use super::*;

    fn caller_at(addr: &str) -> Option<Caller> {
        Some(Caller::new(addr.parse().unwrap(), ClntIdent::CPP(7)))
    }

    #[test]
    fn lease_refcounts_renewal_expiry_and_uses_peer_ip() {
        let mut lease = DeviceLock::default();
        let owner = caller_at("127.0.0.1:2000");
        let reconnect = caller_at("127.0.0.1:3000");
        let foreign_same_pid = caller_at("192.0.2.30:2000");
        assert!(lease.lock(3).is_err());
        as_caller(owner.clone(), || {
            lease.lock(3).unwrap();
            lease.lock(3).unwrap();
        });
        assert!(as_caller(foreign_same_pid, || lease.check()).is_err());
        as_caller(reconnect, || {
            lease.renew().unwrap();
            assert_eq!(lease.unlock(false).unwrap(), 1);
        });
        assert!(lease.check().is_err());
        lease.0.as_mut().unwrap().expires = Instant::now();
        assert!(lease.check().is_ok());
        assert_eq!(lease.status("test").lvalue[0], 0);
        as_caller(owner, || lease.lock(3).unwrap());
        assert!(lease.unlock(true).is_err());
    }
}
