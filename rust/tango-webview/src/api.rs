//! HTTP surface: every route is a thin translation between JSON and one
//! `tango-client` call. No route hardcodes a device, attribute, or command —
//! names always arrive from the browser, which itself only ever got them
//! from `/api/tree` or a device's own `/api/device/{name}` detail.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use tango_client::{AdminOpError, DeviceProxy, Group, InvokeError};
use tango_types::canonical::Attribute;
use tango_types::generated::{AttrQuality, AttributeDim, TimeVal};

use crate::state::AppState;
use crate::tango_json::{
    any_from_type_code, any_to_json, attr_value_from_json, attribute_config_to_json,
    attribute_to_json, command_info_to_json, split_write_value,
};

pub struct ApiError(String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, Json(json!({"error": self.0}))).into_response()
    }
}

fn err<E: std::fmt::Debug>(e: E) -> ApiError {
    ApiError(format!("{e:?}"))
}

type ApiResult = Result<Json<Value>, ApiError>;

async fn get_device(state: &AppState, name: &str) -> Result<DeviceProxy, ApiError> {
    state.device(name).await.ok_or_else(|| {
        ApiError(format!(
            "device {name} not found or currently offline (try POST /api/rescan)"
        ))
    })
}

fn parse_event_type(s: &str) -> Result<tango_client::EventType, ApiError> {
    use tango_client::EventType::*;
    Ok(match s {
        "Change" => Change,
        "Periodic" => Periodic,
        "Archive" => Archive,
        "UserEvent" => UserEvent,
        "AttrConf" => AttrConf,
        "DataReady" => DataReady,
        "InterfaceChange" => InterfaceChange,
        "Pipe" => Pipe,
        "Alarm" => Alarm,
        other => return Err(ApiError(format!("unknown event type {other}"))),
    })
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/tree", get(tree))
        .route("/api/rescan", post(rescan))
        .route("/api/device/{name}", get(device_detail))
        .route("/api/device/{name}/ping", post(device_ping))
        .route("/api/device/{name}/attribute/{attr}/read", get(attr_read))
        .route(
            "/api/device/{name}/attribute/{attr}/write",
            post(attr_write),
        )
        .route("/api/device/{name}/attribute/{attr}/poll", post(attr_poll))
        .route(
            "/api/device/{name}/attribute/{attr}/stop_poll",
            post(attr_stop_poll),
        )
        .route(
            "/api/device/{name}/attribute/{attr}/update_poll_period",
            post(attr_update_poll),
        )
        .route("/api/device/{name}/polling_status", get(polling_status))
        .route("/api/device/{name}/command/{cmd}", post(run_command))
        .route(
            "/api/device/{name}/property/{prop}",
            get(get_property).put(put_property).delete(delete_property),
        )
        .route(
            "/api/device/{name}/attribute/{attr}/property/{prop}",
            get(get_attr_property)
                .put(put_attr_property)
                .delete(delete_attr_property),
        )
        .route("/api/device/{name}/lock", post(lock))
        .route("/api/device/{name}/unlock", post(unlock))
        .route("/api/device/{name}/lock_status", get(lock_status))
        .route("/api/device/{name}/subscribe", post(subscribe))
        .route("/api/device/{name}/subscriptions", get(list_subscriptions))
        .route("/api/subscribe/{id}/stop", post(unsubscribe))
        .route("/api/device/{name}/sink/start", post(sink_start))
        .route("/api/device/{name}/sink/stop", post(sink_stop))
        .route("/api/pump/metrics", get(pump_metrics))
        .route("/api/pump/last_values", get(pump_last_values))
        .route("/api/ws", get(ws))
        .route("/api/group/ping", post(group_ping))
        .route("/api/group/command", post(group_command))
        .route("/api/group/read_attribute", post(group_read_attribute))
        .with_state(state)
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

async fn tree(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.tree().await))
}

async fn rescan(State(state): State<Arc<AppState>>) -> ApiResult {
    state.rescan().await;
    Ok(Json(state.tree().await))
}

async fn device_detail(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> ApiResult {
    let proxy = get_device(&state, &name).await?;

    let dev_state = proxy.state().await.map(|s| format!("{s:?}")).ok();
    let status = proxy.status().await.ok();
    let info = proxy.info().await.ok();
    let adm_name = proxy.adm_name().await.ok();
    let attrs = proxy.all_attribute_config().await.map_err(err)?;
    let cmds = proxy.command_list_query().await.map_err(err)?;
    let polling = proxy.polling_status().await.unwrap_or_default();
    let locked = proxy.is_locked().await.unwrap_or(false);
    let locked_by_me = proxy.is_locked_by_me().await.unwrap_or(false);
    let (host, port) = proxy.endpoint();

    Ok(Json(json!({
        "name": name,
        "type_id": proxy.type_id,
        "idl_version": proxy.idl_version(),
        "endpoint": {"host": host, "port": port},
        "state": dev_state,
        "status": status,
        "adm_name": adm_name,
        "info": info.map(|i| json!({
            "dev_class": i.dev_class,
            "server_id": i.server_id,
            "server_host": i.server_host,
            "server_version": i.server_version,
            "doc_url": i.doc_url,
        })),
        "attributes": attrs.iter().map(attribute_config_to_json).collect::<Vec<_>>(),
        "commands": cmds.iter().map(command_info_to_json).collect::<Vec<_>>(),
        "polling_status": polling,
        "locked": locked,
        "locked_by_me": locked_by_me,
    })))
}

async fn device_ping(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    match proxy.ping().await {
        Ok(()) => Ok(Json(json!({"ok": true}))),
        Err(e) => Ok(Json(json!({"ok": false, "error": format!("{e:?}")}))),
    }
}

async fn attr_read(
    State(state): State<Arc<AppState>>,
    Path((name, attr)): Path<(String, String)>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let a = proxy.read_attribute(&attr).await.map_err(err)?;
    Ok(Json(attribute_to_json(&a)))
}

async fn attr_write(
    State(state): State<Arc<AppState>>,
    Path((name, attr)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;

    // Re-fetch this attribute's own config right before writing: the
    // authoritative, always-current source for `data_type`/`data_format` —
    // discovered fresh, never cached client-side state we could get stale.
    let configs = proxy.get_attribute_config(&[&attr]).await.map_err(err)?;
    let cfg = configs
        .into_iter()
        .next()
        .ok_or_else(|| ApiError(format!("no such attribute {attr}")))?;

    let value = body.get("value").cloned().unwrap_or(Value::Null);
    let (values, strings, bools) = split_write_value(&value);
    let union = attr_value_from_json(cfg.data_type, &values, &strings, &bools).map_err(ApiError)?;
    let len = values.len().max(strings.len()).max(bools.len()).max(1) as i32;

    let attribute = Attribute {
        value: union,
        quality: AttrQuality::ATTR_VALID,
        time: TimeVal {
            tv_sec: 0,
            tv_usec: 0,
            tv_nsec: 0,
        },
        name: attr.clone(),
        r_dim: AttributeDim { dim_x: 0, dim_y: 0 },
        w_dim: AttributeDim {
            dim_x: len,
            dim_y: 0,
        },
        err_list: Vec::new(),
        data_format: Some(cfg.data_format),
        data_type: Some(cfg.data_type),
    };
    proxy.write_attribute(&attribute).await.map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct PeriodReq {
    period_ms: i32,
}

/// `true` for the `API_AlreadyPolled` `DevFailed` that `AddObjPolling`
/// raises on an object the server (or a previous session) is already
/// polling — the one fault `attr_poll` recovers from by switching to
/// `UpdObjPollingPeriod` instead (tango-client's `ops/polling.rs` leaves
/// that add-or-update decision to callers, deliberately).
fn is_already_polled(e: &AdminOpError) -> bool {
    matches!(
        e,
        AdminOpError::Invoke(InvokeError::DevFailed(failed))
            if failed.errors.first().is_some_and(|d| d.reason == "API_AlreadyPolled")
    )
}

async fn attr_poll(
    State(state): State<Arc<AppState>>,
    Path((name, attr)): Path<(String, String)>,
    Json(body): Json<PeriodReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    match proxy.poll_attribute(&attr, body.period_ms).await {
        Ok(()) => {}
        Err(e) if is_already_polled(&e) => {
            proxy
                .update_attribute_poll_period(&attr, body.period_ms)
                .await
                .map_err(err)?;
        }
        Err(e) => return Err(err(e)),
    }
    Ok(Json(json!({"ok": true})))
}

async fn attr_stop_poll(
    State(state): State<Arc<AppState>>,
    Path((name, attr)): Path<(String, String)>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    proxy.stop_poll_attribute(&attr).await.map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

async fn attr_update_poll(
    State(state): State<Arc<AppState>>,
    Path((name, attr)): Path<(String, String)>,
    Json(body): Json<PeriodReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    proxy
        .update_attribute_poll_period(&attr, body.period_ms)
        .await
        .map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

async fn polling_status(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let lines = proxy.polling_status().await.map_err(err)?;
    Ok(Json(json!({"lines": lines})))
}

#[derive(Deserialize)]
struct CommandReq {
    in_type: i32,
    #[serde(default)]
    value: Value,
}

async fn run_command(
    State(state): State<Arc<AppState>>,
    Path((name, cmd)): Path<(String, String)>,
    Json(body): Json<CommandReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let argin = any_from_type_code(body.in_type, &body.value).map_err(ApiError)?;
    let reply = proxy.command_inout(&cmd, argin).await.map_err(err)?;
    Ok(Json(json!({"result": any_to_json(&reply)})))
}

async fn get_property(
    State(state): State<Arc<AppState>>,
    Path((name, prop)): Path<(String, String)>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let props = proxy.get_property(&[&prop]).await.map_err(err)?;
    Ok(Json(
        json!({"values": props.get(&prop).cloned().unwrap_or_default()}),
    ))
}

#[derive(Deserialize)]
struct PropReq {
    values: Vec<String>,
}

async fn put_property(
    State(state): State<Arc<AppState>>,
    Path((name, prop)): Path<(String, String)>,
    Json(body): Json<PropReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let mut props = HashMap::new();
    props.insert(prop, body.values);
    proxy.put_property(&props).await.map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

async fn delete_property(
    State(state): State<Arc<AppState>>,
    Path((name, prop)): Path<(String, String)>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    proxy.delete_property(&[&prop]).await.map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

async fn get_attr_property(
    State(state): State<Arc<AppState>>,
    Path((name, attr, prop)): Path<(String, String, String)>,
) -> ApiResult {
    let result = state
        .db
        .get_device_attribute_property(&name, &[&attr])
        .await
        .map_err(err)?;
    let values = result
        .attributes
        .get(&attr)
        .and_then(|p| p.get(&prop))
        .cloned()
        .unwrap_or_default();
    Ok(Json(json!({"values": values})))
}

async fn put_attr_property(
    State(state): State<Arc<AppState>>,
    Path((name, attr, prop)): Path<(String, String, String)>,
    Json(body): Json<PropReq>,
) -> ApiResult {
    let mut props = HashMap::new();
    props.insert(prop, body.values);
    let mut attributes = HashMap::new();
    attributes.insert(attr, props);
    state
        .db
        .put_device_attribute_property(&name, &attributes)
        .await
        .map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

async fn delete_attr_property(
    State(state): State<Arc<AppState>>,
    Path((name, attr, prop)): Path<(String, String, String)>,
) -> ApiResult {
    state
        .db
        .delete_device_attribute_property(&name, &attr, &[&prop])
        .await
        .map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct LockReq {
    validity_secs: i32,
}

async fn lock(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(body): Json<LockReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    proxy.lock(body.validity_secs).await.map_err(err)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct UnlockReq {
    #[serde(default)]
    force: bool,
}

async fn unlock(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(body): Json<UnlockReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let remaining = proxy.unlock(body.force).await.map_err(err)?;
    Ok(Json(json!({"remaining_devices": remaining})))
}

async fn lock_status(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let status = proxy.locking_status().await.map_err(err)?;
    let locked = proxy.is_locked().await.unwrap_or(false);
    let locked_by_me = proxy.is_locked_by_me().await.unwrap_or(false);
    let locker = proxy.get_locker().await.ok().flatten();
    Ok(Json(json!({
        "status": status,
        "locked": locked,
        "locked_by_me": locked_by_me,
        "locker": locker.map(|l| json!({
            "pid": l.pid, "host": l.locker_host, "class": l.locker_class,
        })),
    })))
}

#[derive(Deserialize)]
struct SubReq {
    attr: String,
    event_type: String,
}

async fn subscribe(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(body): Json<SubReq>,
) -> ApiResult {
    // The pump would accept any name and retry it forever; validating the
    // device against discovery first keeps a typo a fast 400 instead of a
    // silent pending subscription.
    let _ = get_device(&state, &name).await?;
    let et = parse_event_type(&body.event_type)?;
    let id = state
        .events
        .start_stream(name, body.attr, et)
        .await
        .map_err(ApiError)?;
    Ok(Json(json!({"sub_id": id})))
}

async fn unsubscribe(State(state): State<Arc<AppState>>, Path(id): Path<u64>) -> ApiResult {
    let stopped = state.events.stop_stream(id).await;
    Ok(Json(json!({"stopped": stopped})))
}

/// The source of truth for "what's subscribed on this device right now" —
/// the browser calls this whenever a device is (re-)selected so its Sub/Unsub
/// buttons reflect real server state instead of client-side memory that can
/// desync across a device switch or a page reload. `live` is the pump's
/// pending-vs-connected status per subscription.
async fn list_subscriptions(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> ApiResult {
    let subs = state.events.list_streams(&name).await;
    Ok(Json(json!(subs
        .iter()
        .map(|(id, attr, event_type, live)| json!({
            "sub_id": id, "attr": attr, "event_type": event_type, "live": live,
        }))
        .collect::<Vec<_>>())))
}

#[derive(Deserialize)]
struct SinkReq {
    #[serde(default)]
    attrs: Vec<String>,
    event_type: String,
    // The pre-pump per-request `max_rows`/`max_age_ms` knobs are gone: the
    // pump batches globally, configured at boot (TANGO_WEBVIEW_BATCH_ROWS /
    // TANGO_WEBVIEW_BATCH_AGE_MS); extra JSON fields from an old client are
    // simply ignored by serde.
}

async fn sink_start(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(body): Json<SinkReq>,
) -> ApiResult {
    let proxy = get_device(&state, &name).await?;
    let et = parse_event_type(&body.event_type)?;
    let attrs = if body.attrs.is_empty() {
        proxy.attribute_list().await.map_err(err)?
    } else {
        body.attrs
    };
    let result = state
        .events
        .start_sink(name, attrs, et)
        .await
        .map_err(ApiError)?;
    Ok(Json(result))
}

/// The pump's own health counters — same numbers the `pump_metrics` SSE
/// message pushes every couple of seconds, for a one-shot poll.
async fn pump_metrics(State(state): State<Arc<AppState>>) -> ApiResult {
    let s = state.pump.metrics();
    Ok(Json(json!({
        "events": s.events,
        "error_events": s.error_events,
        "batches": s.batches,
        "batch_rows_max": s.batch_rows_max,
        "sink_missed": s.sink_missed,
        "active_subscriptions": s.active_subscriptions,
        "subscribe_failures": s.subscribe_failures,
        "heartbeat_losses": s.heartbeat_losses,
        "keepalive_rebuilds": s.keepalive_rebuilds,
        "keepalive_failures": s.keepalive_failures,
    })))
}

/// The pump's query leg (docs/19): the last event seen for every currently
/// subscribed attribute, straight from the `LastValues` cache — zero device
/// traffic, the exact shape a GraphQL "current value" resolver would serve.
async fn pump_last_values(State(state): State<Arc<AppState>>) -> ApiResult {
    let cache = state
        .pump
        .last_values()
        .expect("pump built with last_values");
    let mut values: Vec<Value> = cache
        .all()
        .iter()
        .map(|ev| crate::events::event_json(ev))
        .collect();
    values.sort_by_key(|v| {
        format!(
            "{}/{}",
            v["device"].as_str().unwrap_or(""),
            v["attr_name"].as_str().unwrap_or("")
        )
    });
    Ok(Json(json!({"count": values.len(), "values": values})))
}

async fn sink_stop(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> ApiResult {
    let stopped = state.events.stop_sink(&name).await;
    Ok(Json(json!({"stopped": stopped})))
}

/// The live-event feed. `EventHub` builds each frame once (a small JSON
/// envelope + a binary region of raw array bytes) and broadcasts `Bytes`, so
/// every connected tab is a refcount clone, not a re-serialization; here we
/// just relay each frame as one binary WebSocket message.
async fn ws(State(state): State<Arc<AppState>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| ws_loop(socket, state))
}

async fn ws_loop(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.events.feed();
    loop {
        tokio::select! {
            // Server -> browser: relay every frame as a binary message.
            frame = rx.recv() => match frame {
                Ok(bytes) => {
                    if socket.send(Message::Binary(bytes)).await.is_err() {
                        break; // client gone
                    }
                }
                // Lagged just means this tab couldn't keep up with the burst;
                // the bus is fine, keep relaying from wherever it is now.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            // Browser -> server: we send nothing meaningful upstream, but we
            // must poll the socket so a client Close (or transport error) ends
            // this task instead of leaking a `broadcast::Receiver`. axum
            // answers pings automatically.
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

#[derive(Deserialize)]
struct GroupPatternReq {
    pattern: String,
}

fn add_failed_to_json(skipped: Vec<(String, tango_client::GroupError)>) -> Value {
    json!(skipped
        .into_iter()
        .map(|(name, e)| json!({"device": name, "error": format!("{e:?}")}))
        .collect::<Vec<_>>())
}

async fn group_ping(
    State(_state): State<Arc<AppState>>,
    Json(body): Json<GroupPatternReq>,
) -> ApiResult {
    let mut group = Group::new("adhoc");
    let skipped = group.add(&body.pattern).await.map_err(err)?;
    let alive = group.ping(true).await;
    Ok(Json(json!({
        "matched": group.get_device_list(true),
        "all_alive": alive,
        "add_failed": add_failed_to_json(skipped),
    })))
}

#[derive(Deserialize)]
struct GroupCommandReq {
    pattern: String,
    command: String,
    in_type: i32,
    #[serde(default)]
    value: Value,
}

async fn group_command(
    State(_state): State<Arc<AppState>>,
    Json(body): Json<GroupCommandReq>,
) -> ApiResult {
    let mut group = Group::new("adhoc");
    let skipped = group.add(&body.pattern).await.map_err(err)?;
    let argin = any_from_type_code(body.in_type, &body.value).map_err(ApiError)?;
    let replies = group.command_inout(&body.command, argin, true).await;
    Ok(Json(json!({
        "results": replies
            .iter()
            .map(|r| json!({
                "device": r.device,
                "skipped": r.is_skipped(),
                "ok": r.is_ok(),
                "result": match &r.result {
                    None => Value::Null,
                    Some(Ok(v)) => any_to_json(v),
                    Some(Err(e)) => json!({"error": format!("{e:?}")}),
                },
            }))
            .collect::<Vec<_>>(),
        "add_failed": add_failed_to_json(skipped),
    })))
}

#[derive(Deserialize)]
struct GroupReadAttrReq {
    pattern: String,
    attr: String,
}

async fn group_read_attribute(
    State(_state): State<Arc<AppState>>,
    Json(body): Json<GroupReadAttrReq>,
) -> ApiResult {
    let mut group = Group::new("adhoc");
    let skipped = group.add(&body.pattern).await.map_err(err)?;
    let replies = group.read_attribute(&body.attr, true).await;
    Ok(Json(json!({
        "results": replies
            .iter()
            .map(|r| json!({
                "device": r.device,
                "skipped": r.is_skipped(),
                "ok": r.is_ok(),
                "result": match &r.result {
                    None => Value::Null,
                    Some(Ok(a)) => attribute_to_json(a),
                    Some(Err(e)) => json!({"error": format!("{e:?}")}),
                },
            }))
            .collect::<Vec<_>>(),
        "add_failed": add_failed_to_json(skipped),
    })))
}
