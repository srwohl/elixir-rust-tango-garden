//! Publication lifecycle for Tango Database device exports.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use tango_client::{Database, DbDeviceInfo, DbError};
use tango_iiop::ior::Ior;
use tango_types::generated::DevInfo;

use crate::giop_dispatch::DEVICE_REPO_ID;
use crate::registry::DeviceRegistry;
use crate::runner::{Endpoints, ServerError};

const DB_TIMEOUT: Duration = Duration::from_secs(3);
const HOST: &str = "localhost";
const VERSION: i32 = 5;

struct Offer {
    name: String,
    ior: String,
}

enum ExportMode {
    Probe,
    Extended,
    Legacy,
}

impl ExportMode {
    async fn export(
        &mut self,
        name: &str,
        quic_configured: bool,
        extended: impl Future<Output = Result<(), DbError>>,
        legacy: impl Future<Output = Result<(), DbError>>,
    ) -> Result<(), ServerError> {
        if !matches!(self, Self::Legacy) {
            // Switching after a successful extended export would split publication.
            let can_fallback = matches!(self, Self::Probe);
            *self = rpc("DbExportDeviceEndpoints", name, async {
                match extended.await {
                    Ok(()) => Ok(Self::Extended),
                    Err(err) if can_fallback && err.is_command_not_found() => Ok(Self::Legacy),
                    Err(err) => Err(err),
                }
            })
            .await?;
            if matches!(self, Self::Extended) {
                return Ok(());
            }
            if quic_configured {
                eprintln!(
                    "Database does not support DbExportDeviceEndpoints; using IOR-only registration (QUIC endpoints will not be advertised)"
                );
            }
        }
        rpc("DbExportDevice", name, legacy).await
    }
}

pub(crate) struct Publication {
    db: Database,
    server: String,
    mode: ExportMode,
    registered: Vec<String>,
    attempted: Vec<Offer>,
    info: HashMap<String, DevInfo>,
}

impl Publication {
    pub(crate) async fn publish(
        addr: SocketAddr,
        server: &str,
        registry: &DeviceRegistry,
        endpoints: Endpoints,
    ) -> Result<Self, ServerError> {
        let db = Database::from_corbaloc(&addr.ip().to_string(), addr.port())
            .map_err(|err| db_error(format!("connect to {addr}: {err:?}")))?;
        let admin = registry
            .admin_name()
            .expect("Database runner has an admin object");
        let objects = registry.objects();
        let mut device_info = HashMap::with_capacity(objects.len());

        // Preflight every definition before changing any export. Object keys in
        // an IOR stay opaque; the registered key on this listener is the source.
        for (name, _) in &objects {
            let info = preflight(&db, server, name, name == &admin).await?;
            device_info.insert(
                (*name).to_owned(),
                DevInfo {
                    dev_class: info.class,
                    server_id: info.server,
                    server_host: HOST.into(),
                    server_version: VERSION,
                    doc_url: String::new(),
                },
            );
        }

        // Encode all offers before making the first Database write.
        let offers = objects
            .into_iter()
            .map(|(name, key)| {
                let alternatives = match endpoints.quic {
                    Some(addr) => vec![tango_giop::quic::Endpoint {
                        addr,
                        object_key: key.to_vec(),
                    }
                    .encode()
                    .map_err(|error| db_error(format!("offer for {name}: {error}")))?],
                    None => Vec::new(),
                };
                let ior = Ior::build(
                    DEVICE_REPO_ID,
                    endpoints.iiop.ip().to_string(),
                    endpoints.iiop.port(),
                    key.to_vec(),
                )
                .encode();
                Ok((
                    Offer {
                        name: name.into(),
                        ior,
                    },
                    alternatives,
                ))
            })
            .collect::<Result<Vec<_>, ServerError>>()?;
        let mut publication = Self {
            db,
            // SQLite inventories and unexports by the exact stored server name.
            server: device_info
                .get(admin)
                .map_or(server, |info| info.server_id.as_str())
                .to_owned(),
            mode: ExportMode::Probe,
            registered: offers.iter().map(|(offer, _)| offer.name.clone()).collect(),
            attempted: Vec::new(),
            info: device_info,
        };
        let pid = std::process::id().to_string();
        let version = VERSION.to_string();
        for (offer, alternatives) in offers {
            let result = publication
                .mode
                .export(
                    &offer.name,
                    endpoints.quic.is_some(),
                    publication.db.export_device_endpoints(
                        &offer.name,
                        &offer.ior,
                        HOST,
                        &pid,
                        &version,
                        &alternatives,
                    ),
                    publication
                        .db
                        .export_device(&offer.name, &offer.ior, HOST, &pid, &version),
                )
                .await;
            // A timed-out Database write may have committed; include it in
            // rollback, but only unexport if the IOR still belongs to us.
            publication.attempted.push(offer);
            if let Err(error) = result {
                return match publication.withdraw().await {
                    Ok(()) => Err(error),
                    Err(rollback) => Err(db_error(format!("{error}; rollback failed: {rollback}"))),
                };
            }
        }
        Ok(publication)
    }

    pub(crate) fn take_info(&mut self) -> HashMap<String, DevInfo> {
        std::mem::take(&mut self.info)
    }

    pub(crate) async fn withdraw(self) -> Result<(), ServerError> {
        let mut failures = Vec::new();
        let mut no_ops = Vec::new();
        for offer in self.attempted.iter().rev() {
            match self.withdraw_offer(offer).await {
                Ok(true) => no_ops.push(offer.name.as_str()),
                Ok(false) => (),
                Err(err) => failures.push(err.to_string()),
            }
        }
        if !no_ops.is_empty() {
            let result = if failures.is_empty() {
                self.withdraw_legacy_server().await
            } else {
                Err(db_error(
                    "skipped DbUnExportServer after per-device errors".into(),
                ))
            };
            if let Err(err) = result {
                failures.push(format!(
                    "DbUnExportDevice left exports active for {}: {err}",
                    no_ops.join(", ")
                ));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(db_error(format!(
                "failed to withdraw exports: {}",
                failures.join("; ")
            )))
        }
    }

    // True means a legacy per-device command acknowledged the write but left
    // our export unchanged (as on stock PyTango 10.3.2 SQLite).
    async fn withdraw_offer(&self, offer: &Offer) -> Result<bool, ServerError> {
        let name = &offer.name;
        let before = self.device_info(name).await?;
        if !before.exported || before.ior != offer.ior {
            return Ok(false);
        }
        let legacy = matches!(self.mode, ExportMode::Legacy);
        if legacy && !before.server.eq_ignore_ascii_case(&self.server) {
            return Err(db_error(format!(
                "refusing DbUnExportDevice for {name}: registered to {:?}, expected {:?}",
                before.server, self.server
            )));
        }
        rpc("DbUnExportDevice", name, self.db.unexport_device(name)).await?;
        if !legacy {
            return Ok(false);
        }
        let after = self.device_info(name).await?;
        if !after.exported {
            return Ok(false);
        }
        if after != before {
            return Err(db_error(format!(
                "export for {name} changed during DbUnExportDevice; cannot verify ownership"
            )));
        }
        Ok(true)
    }

    async fn device_info(&self, name: &str) -> Result<DbDeviceInfo, ServerError> {
        rpc("DbGetDeviceInfo", name, self.db.device_info(name)).await
    }

    async fn withdraw_legacy_server(&self) -> Result<(), ServerError> {
        let server = &self.server;
        let devices = rpc(
            "DbGetDeviceClassList",
            server,
            self.db.device_class_list(server),
        )
        .await?;
        let mut inventory = Vec::with_capacity(devices.len());
        for (name, class) in devices {
            let info = self.device_info(&name).await?;
            inventory.push((name, class, info));
        }
        let owned = owned_inventory_exports(server, &self.registered, &self.attempted, &inventory)?;
        if owned.is_empty() {
            return Ok(());
        }
        // The standard commands do not offer atomic compare-and-unexport.
        rpc("DbUnExportServer", server, self.db.unexport_server(server)).await?;
        for name in owned {
            if self.device_info(name).await?.exported {
                return Err(db_error(format!(
                    "{name} is still exported after DbUnExportServer for {server}"
                )));
            }
        }
        Ok(())
    }
}

fn owned_inventory_exports<'a>(
    server: &str,
    registered: &[String],
    attempted: &[Offer],
    inventory: &'a [(String, String, DbDeviceInfo)],
) -> Result<Vec<&'a str>, ServerError> {
    let refuse = |reason| db_error(format!("refusing DbUnExportServer for {server}: {reason}"));
    let attempted_iors: HashMap<_, _> = attempted
        .iter()
        .map(|offer| (offer.name.as_str(), offer.ior.as_str()))
        .collect();
    let mut seen = HashSet::new();
    let mut owned = Vec::new();
    for (name, class, info) in inventory {
        if !valid_name(name) {
            return Err(refuse(format!("invalid device name {name:?} in inventory")));
        }
        if !seen.insert(name.as_str()) {
            return Err(refuse(format!("duplicate device {name} in inventory")));
        }
        if info.server != server || !info.class.eq_ignore_ascii_case(class) {
            return Err(refuse(format!(
                "inventory for {name} lists class {class:?}, but DbGetDeviceInfo reports server {:?} and class {:?}",
                info.server, info.class
            )));
        }
        if info.exported {
            match attempted_iors.get(name.as_str()) {
                None => {
                    return Err(refuse(format!(
                        "active export for unattempted device {name}"
                    )))
                }
                Some(&ior) if info.ior != ior => {
                    return Err(refuse(format!(
                        "active export for {name} has a different IOR"
                    )));
                }
                Some(_) => owned.push(name.as_str()),
            }
        }
    }
    for name in registered {
        if !seen.contains(name.as_str()) {
            return Err(refuse(format!(
                "inventory is missing registered device {name}"
            )));
        }
    }
    Ok(owned)
}

pub(crate) async fn preflight(
    db: &Database,
    server: &str,
    name: &str,
    admin: bool,
) -> Result<DbDeviceInfo, ServerError> {
    if !valid_name(name) {
        return Err(db_error(format!(
            "{name:?} is not a canonical lower-case device name"
        )));
    }
    let info = rpc("DbGetDeviceInfo", name, db.device_info(name)).await?;
    if !info.server.eq_ignore_ascii_case(server)
        || admin != info.class.eq_ignore_ascii_case("DServer")
    {
        return Err(db_error(format!("definition for {name} has server {:?} and class {:?}; expected ownership by {server} and the matching admin/application role", info.server, info.class)));
    }
    if info.exported {
        return Err(db_error(format!(
            "{name} already has an active export; refuse to replace it"
        )));
    }
    Ok(info)
}

fn valid_name(name: &str) -> bool {
    name.split('/').count() == 3
        && name.split('/').all(|part| !part.is_empty())
        && !name
            .chars()
            .any(|c| c == '*' || c.is_whitespace() || c.is_uppercase() || c.is_control())
}

pub(crate) async fn rpc<T>(
    command: &str,
    name: &str,
    call: impl Future<Output = Result<T, DbError>>,
) -> Result<T, ServerError> {
    match tokio::time::timeout(DB_TIMEOUT, call).await {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(err)) => Err(db_error(format!("{command} for {name}: {err:?}"))),
        Err(_) => Err(db_error(format!("{command} for {name} timed out"))),
    }
}

fn db_error(message: String) -> ServerError {
    ServerError::Database(message)
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use tango_client::InvokeError;

    use super::*;
    use crate::dispatch::{command_not_found, dev_failed};

    fn missing_extended_command() -> DbError {
        DbError::Invoke(InvokeError::DevFailed(command_not_found(
            "DbExportDeviceEndpoints",
        )))
    }

    async fn unexpected_export() -> Result<(), DbError> {
        panic!("unexpected export call");
    }

    #[tokio::test]
    async fn missing_extended_command_selects_legacy_for_remaining_offers() {
        let mut mode = ExportMode::Probe;
        let mut legacy_calls = 0;
        mode.export(
            "sys/test/1",
            true,
            ready(Err(missing_extended_command())),
            async {
                legacy_calls += 1;
                Ok(())
            },
        )
        .await
        .unwrap();
        mode.export("sys/test/2", true, unexpected_export(), async {
            legacy_calls += 1;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(legacy_calls, 2);
    }

    #[tokio::test]
    async fn missing_extended_command_after_a_success_is_an_export_error() {
        let mut mode = ExportMode::Probe;
        mode.export("sys/test/1", true, ready(Ok(())), unexpected_export())
            .await
            .unwrap();
        let err = mode
            .export(
                "sys/test/2",
                true,
                ready(Err(missing_extended_command())),
                unexpected_export(),
            )
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("DbExportDeviceEndpoints for sys/test/2"));
    }

    #[tokio::test]
    async fn other_extended_errors_do_not_select_legacy() {
        for err in [
            DbError::MalformedReply("invalid export reply".into()),
            DbError::Invoke(InvokeError::DevFailed(dev_failed(
                "API_NotAllowed",
                "export not allowed",
            ))),
            DbError::Invoke(InvokeError::Io("connection lost".into())),
        ] {
            let mut mode = ExportMode::Probe;
            assert!(mode
                .export("sys/test/1", true, ready(Err(err)), unexpected_export())
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn legacy_export_timeout_preserves_mode_for_rollback() {
        let mut mode = ExportMode::Probe;
        let err = mode
            .export(
                "sys/test/1",
                false,
                ready(Err(missing_extended_command())),
                pending(),
            )
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("DbExportDevice for sys/test/1 timed out"));
        assert!(matches!(mode, ExportMode::Legacy));
    }

    const TEST_SERVER: &str = "Test/1";

    fn inventory_row(name: &str, exported: bool, ior: &str) -> (String, String, DbDeviceInfo) {
        (
            name.into(),
            "Test".into(),
            DbDeviceInfo {
                exported,
                ior: ior.into(),
                server: TEST_SERVER.into(),
                class: "Test".into(),
            },
        )
    }

    #[test]
    fn legacy_inventory_accepts_owned_exports_and_inactive_definitions() {
        let attempted = [Offer {
            name: "sys/test/1".into(),
            ior: "IOR:owned".into(),
        }];
        let registered = ["sys/test/1".into(), "sys/test/2".into()];
        let inventory = [
            inventory_row("sys/test/1", true, "IOR:owned"),
            inventory_row("sys/test/2", false, "IOR:stale"),
            inventory_row("sys/test/3", false, ""),
        ];
        assert_eq!(
            owned_inventory_exports(TEST_SERVER, &registered, &attempted, &inventory).unwrap(),
            ["sys/test/1"]
        );
    }

    #[test]
    fn legacy_inventory_rejects_foreign_or_unverifiable_exports() {
        let attempted = [Offer {
            name: "sys/test/1".into(),
            ior: "IOR:owned".into(),
        }];
        let registered = ["sys/test/1".into(), "sys/test/2".into()];
        let owned = inventory_row("sys/test/1", true, "IOR:owned");
        let inactive = inventory_row("sys/test/2", false, "");
        let mut wrong_server = inactive.clone();
        wrong_server.2.server = "Other/1".into();
        let mut wrong_class = inactive.clone();
        wrong_class.2.class = "Other".into();
        for (inventory, expected) in [
            (vec![owned.clone()], "missing registered device sys/test/2"),
            (
                vec![owned.clone(), inactive.clone(), inactive.clone()],
                "duplicate device",
            ),
            (
                vec![owned.clone(), wrong_server],
                "reports server \"Other/1\"",
            ),
            (vec![owned.clone(), wrong_class], "and class \"Other\""),
            (
                vec![
                    inventory_row("sys/test/1", true, "IOR:other"),
                    inactive.clone(),
                ],
                "different IOR",
            ),
            (
                vec![
                    owned,
                    inactive,
                    inventory_row("sys/test/3", true, "IOR:other"),
                ],
                "active export for unattempted device",
            ),
        ] {
            let err = owned_inventory_exports(TEST_SERVER, &registered, &attempted, &inventory)
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[tokio::test]
    async fn extended_timeout_does_not_select_legacy() {
        let err = ExportMode::Probe
            .export("sys/test/1", true, pending(), unexpected_export())
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("DbExportDeviceEndpoints for sys/test/1 timed out"));
    }
}
