# Subsystem inventory — the functions we'll need (client / server / database)

A function-level catalogue of the behavioural surface real Tango exposes, from a
deep read of cppTango V11 (`src/client` `DeviceProxy`/`Database`, `src/server`
`DeviceImpl`/`DServerClass`). Companion to docs/15 (the high-level coverage-and-gaps
map): docs/15 says *which layers* are missing, this says *which functions*. None of
this is wire-type work — the wire (docs/13) is complete — it is the API/runtime we
build on top. Compiled 2026-07-01.

## Structural insight

Almost everything here bottoms out in operations we already marshal:

- Client calls are `command_inout` / `read_attributes*` / `write_attributes*` /
  `subscribe_event` over the wire we already encode.
- The **admin device** (`DServer`) and the **Database** are *just device servers* —
  their whole API is `command_inout(string, any)` with a fixed command vocabulary.
  So the Database needs **no new wire machinery**; what's missing is the client-side
  wrapper + the `DbData`/`DbDatum` ⇄ `any` marshalling.

So the remaining work is *runtime + client ergonomics*, not codec.

## Subsystems docs/15 under-listed

Found in this dive, beyond the events/polling/locking/blackbox/admin set already in
docs/15:

- **Asynchronous calls** — `*_asynch` / `*_reply` / `CallBack`: a parallel API on
  the client and the CORBA deferred-reply path on the server.
- **Groups** (`Group`) — one call fanned out across many devices, aggregated replies.
- **`AttributeProxy`** — a single-attribute client proxy over `DeviceProxy`.
- **Forwarded attributes** (`FwdAttr`/`FwdAttribute`) — a server attribute that
  transparently forwards to another device's attribute (root-attribute registry).
- **Telemetry / OpenTelemetry** — live subsystem (~10 admin `*Telemetry*` commands;
  `TraceContext` is already a modelled wire type).
- **Aliases** — device and attribute alias resolution (a Database facet).
- **`ALARM_EVENT`** — a 10th event kind (event 9), newer than the set docs/15 named.

## A. Client level — `DeviceProxy`

| Group | Functions | tango-client module (docs/17/18, as of C9) |
|---|---|---|
| Connect / info | `info` `state` `status` `ping` `name` `adm_name` `description` `alias` `import_info` `get_tango_lib_version` `get_idl_version` `get_server_idl_version` `set/get_timeout_millis` `set/get_source` `set/get_transparency_reconnection` | `device_proxy.rs` + `ops/info.rs` — ✅ built |
| Command | `command_inout` (±arg); async `command_inout_asynch` / `command_inout_reply` / callback; `command_query` `get_command_config` `command_history` | `ops/command.rs` — ✅ built (async collapses to plain `async fn`; `command_history` not yet exposed) |
| Attribute r/w | `read_attribute` `write_attribute(s)` `write_read_attribute`; async `read/write_attribute(s)_asynch` + `*_reply`; `attribute_query` `get/set_attribute_config` `attribute_history` | `ops/attribute.rs` — ✅ built (`attribute_history` not yet exposed) |
| Pipe | `get/set_pipe_config` `read_pipe` `write_pipe` `write_read_pipe` | `ops/pipe.rs` — ✅ built |
| Events | `subscribe_event` `unsubscribe_event`; pull queue `get_events` `event_queue_size` `is_event_queue_empty` `get_last_event_date` | `events.rs` + `tango-zmq-events` — ✅ built (`EventStream`/`EventSink`, stateless subscribe, heartbeat-loss-as-event) |
| Polling ctl | `poll_command` `poll_attribute` `stop_poll_command` `stop_poll_attribute` `is_command_polled` `is_attribute_polled` `get_command_poll_period` `get_attribute_poll_period` `polling_status` | `ops/polling.rs` — ✅ built (thin, forwards to `AdminDevice`) |
| Locking | `lock` `unlock` `is_locked` `is_locked_by_me` `locking_status` `get_locker` | `ops/locking.rs` — ✅ built (thin, forwards to `AdminDevice`) |
| Logging | `add_logging_target` `get_logging_target` `get_logging_level` | `ops/logging.rs` — ✅ built (thin, forwards to `AdminDevice`) |
| Properties | `get/put/delete_property` (device-level; delegates to Database) | `ops/properties.rs` — ✅ built (thin, forwards to `db.rs`) |

Adjacent client classes: `AttributeProxy` (single attribute) — not started;
`Group` (multi-device fan-out) — not started, gap analysis in docs/18;
`ApiUtil` (process-wide singleton: ORB, event consumer, async engine) — built
as `registry.rs`, deliberately minimal (no ORB/engine, just connection +
consumer handles, docs/18 decision 3); `CallBack` (async/event callback base)
— deliberately not ported, collapsed into the `EventStream`/`EventSink`
awaitable surface (docs/18 decision 4).

## B. Device-server level

### Author API (`DeviceImpl` virtuals the implementation provides)

`init_device` (pure) · `delete_device` · `always_executed_hook` · `server_init_hook`
· `read_attr_hardware` / `write_attr_hardware` / `read_attr` · `dev_state` /
`dev_status` · `signal_handler`. Command methods are registered via the
`DeviceClass` command factory (name → in/out type → method), the server-side mirror
of what our IR interface layer already enumerates.

### Admin device (`DServer`) — a second device on every server, all `command_inout`

- **Polling:** `AddObjPolling` `RemObjPolling` `UpdObjPollingPeriod` `StartPolling`
  `StopPolling` `PolledDevice` `DevPollStatus`
- **Events:** `EventSubscriptionChange` `ZmqEventSubscriptionChange`
  `EventConfirmSubscription` `QueryEventChannelIOR` `DevQueryEventSystem`
- **Locking:** `LockDevice` `UnLockDevice` `ReLockDevices` `DevLockStatus`
- **Lifecycle:** `DevRestart` `RestartServer` `Kill` `QueryClass` `QueryDevice`
  `QuerySubDevice` `QueryWizardDevProperty` `QueryWizardClassProperty`
- **Logging:** `AddLoggingTarget` `RemoveLoggingTarget` `SetLoggingLevel`
  `GetLoggingLevel` `StartLogging` `StopLogging`
- **Telemetry:** `{Get,Set}Telemetry{Logging,Tracing,...}` + `{Start,Stop}Telemetry`
  (~10)

### Subsystems behind the admin commands

- **Events** — `EventSupplier` / `ZmqEventSupplier` / `NotifdEventSupplier`; 10 event
  kinds: `change` `periodic` `archive` `user` `attr_conf` `data_ready`
  `interface_change` `pipe` `alarm` (+ `heartbeat`). *Highest-value next subsystem.*
- **Polling** — `PollThread` / `PollRing` / `PollObj`; serves reads from a poll buffer
  per `DevSource`.
- **BlackBox** — per-device ring of recent client requests, fed `ClntIdent` at the
  dispatch boundary (see docs/13/15 — identity is request context, not data).
- **Locking** — `DServer_lock`; exclusive device lock keyed on caller identity.
- **Logging / telemetry** — `Logging`, `DServer_telemetry` (OpenTelemetry).
- **Forwarded attributes** — `FwdAttribute` + `RootAttRegistry`.

## C. Database level

The Tango Database is a device server; the client `Database` class wraps **90
`command_inout` wire commands**. Grouped:

- **Registration:** `DbAddDevice` `DbDeleteDevice` `DbImportDevice` `DbExportDevice`
  `DbUnExportDevice` `DbAddServer` `DbDeleteServer` `DbExportServer`
  `DbUnExportServer` `DbRenameServer`
- **Info:** `DbInfo` `DbGetDeviceInfo` `DbGetClassforDevice`
  `DbGetClassInheritanceForDevice` `DbImportEvent` `DbExportEvent`
- **Properties** — device/class/object/attribute/pipe, each get/put/delete + `*Hist`
  + `*List` (~45 of the 90): `DbGetDeviceProperty` `DbPutDeviceProperty`
  `DbDeleteDeviceProperty` `DbGet/Put/DeleteClassProperty`
  `DbGet/Put/Delete{Device,Class}AttributeProperty`
  `DbGet/Put/Delete{Device,Class}PipeProperty` `DbGetProperty` …
- **Aliases:** `DbGetDeviceAlias` `DbPutDeviceAlias` `DbDeleteDeviceAlias` +
  `Db*AttributeAlias*`
- **Browsing (wildcards):** `DbGetDeviceList` `DbGetDeviceExportedList`
  `DbGetDeviceDomainList` `DbGetDeviceFamilyList` `DbGetDeviceMemberList`
  `DbGetHostList` `DbGetServerList` `DbGetClassList` `DbGetObjectList`
- **Services:** `DbGetServices` `DbRegisterService` `DbGetDataForServerCache`

The read-only slice we already exercise (`Tango.Db` in the BEAM runtime) covers a few
of these (`DbGetDeviceProperty`, import/info); the rest is client-wrapper +
`DbData`/`DbDatum` ⇄ `any` marshalling, plus the 90 handlers if we ever host one.

## Priority note

Order is unchanged from docs/15 (events → GIOP framing in Rust → Elixir consumer →
regen guard → polling/locking/blackbox/admin → bounded C). Of the newly-listed
subsystems: **async** and **groups** are client ergonomics that ride on the same
wire and can come with the Elixir consumer; **forwarded attributes** and **telemetry**
are lower priority; **aliases** come free with the Database client wrapper.
