use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::ws::{close_code, CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bridge_domain::TaskState;
use bridge_protocol::{
    browser_uses_compatibility_mode, default_response, invalid_json_response,
    material_config_response, no_task_response, parse_public_request, request_failed_response,
    send_model_response, task_response, AssetFiles, ConditionType, FilePayload, ProtocolError,
    PublicRequest, TaskConfig,
};
use bridge_storage::{ImportOwner, ImportRecord, IncomingFile, Store, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex, RwLock};
use tokio::task::JoinSet;

use crate::config::{loopback, ServiceConfig, BUILD_ID};
use crate::host::{
    panel_from_wire, read_panel_snapshot, read_preview_input, valid_embedded_input,
    MAX_TASK_SNAPSHOT_BYTES,
};
use crate::preview::generate_preview;
use crate::{ServiceError, ServiceResult};

const DESCRIPTOR_NAME: &str = "bridge.json";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct BridgeDescriptor {
    pub pid: u32,
    pub build_id: String,
    pub public_port: u16,
    pub control_port: u16,
    pub token: String,
    pub started_at: u64,
}

#[derive(Clone)]
struct SharedState {
    store: Arc<Mutex<Store>>,
    panel: Arc<RwLock<PanelState>>,
    connections: Arc<AsyncMutex<HashMap<u64, ConnectionHandle>>>,
    next_connection_id: Arc<AtomicU64>,
    projection_revision: Arc<AtomicU64>,
    projection_lock: Arc<AsyncMutex<()>>,
    shutdown: watch::Sender<bool>,
    service_config: Arc<ServiceConfig>,
    token: Arc<str>,
    public_port: u16,
}

#[derive(Clone)]
struct PanelState {
    config: TaskConfig,
    condition_type: ConditionType,
}

struct ConnectionHandle {
    sender: mpsc::Sender<ConnectionCommand>,
    last_activity: Instant,
}

enum ConnectionCommand {
    Ping(oneshot::Sender<bool>),
    Close,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum ControlCommand {
    Health,
    Shutdown,
    OpenRodin,
    Status,
    BeginImport,
    AckImport,
    FailImport,
    Diagnose {
        host_version: Option<String>,
        host_os: Option<String>,
        session: Option<String>,
    },
    SyncConfig {
        config: Value,
        condition_type: String,
    },
    SubmitTask {
        sid: String,
        task: Value,
    },
    SubmitSnapshot {
        sid: String,
        snapshot: String,
        #[serde(default)]
        replace_active: bool,
    },
    RetryCurrent {
        sid: String,
    },
    Cancel,
    Clear,
    Preview {
        input: String,
        output: String,
    },
    Maintain,
}

pub async fn run_daemon(config: ServiceConfig, token: String) -> ServiceResult<()> {
    config.validate().map_err(ServiceError::Configuration)?;
    validate_token(&token)?;
    fs::create_dir_all(&config.session_root)?;
    fs::create_dir_all(config.session_root.join("host").join("request"))?;

    let public_listener = bind_public(&config).await?;
    let public_port = public_listener.local_addr()?.port();
    let control_listener = TcpListener::bind(loopback(0)).await?;
    let control_port = control_listener.local_addr()?.port();
    let store = Store::open_with_limits(&config.session_root, config.storage_limits, now())?;
    let initial_panel = read_panel_snapshot(&config.session_root).ok().map_or_else(
        || PanelState {
            config: TaskConfig::default(),
            condition_type: ConditionType::Image,
        },
        |panel| PanelState {
            config: panel.config,
            condition_type: panel.condition_type,
        },
    );
    let (shutdown, _) = watch::channel(false);
    let state = SharedState {
        store: Arc::new(Mutex::new(store)),
        panel: Arc::new(RwLock::new(initial_panel)),
        connections: Arc::new(AsyncMutex::new(HashMap::new())),
        next_connection_id: Arc::new(AtomicU64::new(1)),
        projection_revision: Arc::new(AtomicU64::new(1)),
        projection_lock: Arc::new(AsyncMutex::new(())),
        shutdown,
        service_config: Arc::new(config.clone()),
        token: Arc::from(token.clone()),
        public_port,
    };

    let descriptor = BridgeDescriptor {
        pid: std::process::id(),
        build_id: BUILD_ID.to_owned(),
        public_port,
        control_port,
        token,
        started_at: now(),
    };
    write_descriptor(&config.session_root, &descriptor)?;
    update_status_projections(&state, public_port).await;

    let public_app = Router::new()
        .route("/", get(public_upgrade))
        .route("/ws", get(public_upgrade))
        .with_state(state.clone());
    let control_app = Router::new()
        .route("/v1/command", post(control_command))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(state.clone());

    let mut tasks = JoinSet::new();
    tasks.spawn(serve_listener(
        public_listener,
        public_app,
        state.shutdown.subscribe(),
    ));
    tasks.spawn(serve_listener(
        control_listener,
        control_app,
        state.shutdown.subscribe(),
    ));
    tasks.spawn(maintenance_loop(state.clone()));
    tasks.spawn(host_staging_loop(state.clone()));
    if let Some(host_pid) = config.host_pid {
        tasks.spawn(host_monitor(state.clone(), host_pid));
    }

    let mut shutdown_rx = state.shutdown.subscribe();
    while !*shutdown_rx.borrow() {
        if shutdown_rx.changed().await.is_err() {
            break;
        }
    }
    tasks.shutdown().await;
    remove_own_descriptor(&config.session_root, &descriptor);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StagingFileKey {
    modified: Option<SystemTime>,
    length: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PreviewStagingKey {
    marker: Option<StagingFileKey>,
    image_list: Option<StagingFileKey>,
}

#[derive(PartialEq, Eq)]
struct PreviewRequestKey {
    input: PathBuf,
    input_modified: Option<SystemTime>,
    input_length: u64,
    staging: PreviewStagingKey,
}

fn staging_file_key(path: &Path) -> std::io::Result<StagingFileKey> {
    let metadata = fs::metadata(path)?;
    Ok(StagingFileKey {
        modified: metadata.modified().ok(),
        length: metadata.len(),
    })
}

fn preview_staging_key(session_root: &Path) -> PreviewStagingKey {
    let request_root = session_root.join("host").join("request");
    PreviewStagingKey {
        marker: staging_file_key(&request_root.join("preview.txt")).ok(),
        image_list: staging_file_key(&request_root.join("images.txt")).ok(),
    }
}

fn preview_request_key(
    input: PathBuf,
    staging: PreviewStagingKey,
) -> std::io::Result<PreviewRequestKey> {
    let input_metadata = fs::metadata(&input)?;
    Ok(PreviewRequestKey {
        input,
        input_modified: input_metadata.modified().ok(),
        input_length: input_metadata.len(),
        staging,
    })
}

async fn host_staging_loop(state: SharedState) {
    let mut shutdown = state.shutdown.subscribe();
    let mut interval = tokio::time::interval(Duration::from_millis(250));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut observed_panel = None;
    let mut applied_panel = None;
    let mut observed_preview = None;
    let mut last_preview = None;
    loop {
        tokio::select! {
            _ = interval.tick() => {
                let session_root = state.service_config.session_root.clone();
                let panel_key = staging_file_key(&session_root.join("host").join("request").join("panel.ini")).ok();
                if panel_key.is_some() && panel_key == observed_panel && panel_key != applied_panel {
                    let panel_root = session_root.clone();
                    if let Ok(Ok(panel)) = tokio::task::spawn_blocking(move || read_panel_snapshot(&panel_root)).await {
                        let mut current = state.panel.write().await;
                        current.config = panel.config;
                        current.condition_type = panel.condition_type;
                        applied_panel = panel_key;
                    }
                }
                observed_panel = panel_key;

                let preview_key = preview_staging_key(&session_root);
                if preview_key.marker.is_some() && Some(preview_key) == observed_preview {
                    let preview_root = session_root.clone();
                    let request = tokio::task::spawn_blocking(move || {
                        let input = read_preview_input(&preview_root).map_err(std::io::Error::other)?;
                        let key = preview_request_key(input, preview_key)?;
                        Ok::<_, std::io::Error>(key)
                    }).await;
                    if let Ok(Ok(key)) = request {
                        if last_preview.as_ref() != Some(&key) {
                            let output = session_root.join("host").join("status").join("preview.png");
                            let input = key.input.clone();
                            let generated = tokio::task::spawn_blocking({
                                let output = output.clone();
                                move || generate_preview(&input, &output)
                            })
                            .await;
                            if matches!(generated, Ok(Ok(()))) {
                                let current_staging = preview_staging_key(&session_root);
                                if current_staging == key.staging && current_staging.marker.is_some() {
                                    last_preview = Some(key);
                                } else {
                                    let _ = fs::remove_file(output);
                                }
                            }
                        }
                    }
                }
                observed_preview = Some(preview_key);
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() { break; }
            }
        }
    }
}

async fn bind_public(config: &ServiceConfig) -> ServiceResult<TcpListener> {
    let mut last_error = None;
    for port in config.public_ports.clone() {
        match TcpListener::bind(loopback(port)).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => last_error = Some(error),
            Err(error) => return Err(error.into()),
        }
    }
    Err(last_error
        .unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no port"))
        .into())
}

async fn serve_listener(
    listener: TcpListener,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            while !*shutdown.borrow() {
                if shutdown.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    if result.is_err() {
        // The descriptor and health endpoint expose failure without leaking local paths.
    }
}

async fn public_upgrade(
    State(state): State<SharedState>,
    headers: HeaderMap,
    websocket: WebSocketUpgrade,
) -> Response {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    if !origin.is_some_and(|origin| state.service_config.allowed_origins.contains(origin)) {
        return StatusCode::FORBIDDEN.into_response();
    }
    websocket
        .max_message_size(state.service_config.max_message_size)
        .max_frame_size(state.service_config.max_message_size)
        .on_upgrade(move |socket| connection_loop(state, socket))
}

async fn connection_loop(state: SharedState, mut socket: WebSocket) {
    let id = state.next_connection_id.fetch_add(1, Ordering::Relaxed);
    let (commands, mut command_rx) = mpsc::channel(2);
    state.connections.lock().await.insert(
        id,
        ConnectionHandle {
            sender: commands,
            last_activity: Instant::now(),
        },
    );
    let mut compatibility_mode = false;
    let mut pending_ping: Option<oneshot::Sender<bool>> = None;

    loop {
        tokio::select! {
            message = socket.recv() => {
                let Some(Ok(message)) = message else { break };
                if let Some(handle) = state.connections.lock().await.get_mut(&id) {
                    handle.last_activity = Instant::now();
                }
                match message {
                    Message::Text(text) => {
                        let request = parse_public_request(text.as_str());
                        if let Ok(PublicRequest::SendModel(probe)) = &request {
                            if probe.browser.is_some() {
                                compatibility_mode = browser_uses_compatibility_mode(probe.browser.as_deref());
                            }
                        }
                        if let Ok(PublicRequest::PingClientReturn { live }) = &request {
                            if let Some(reply) = pending_ping.take() {
                                let _ = reply.send(*live);
                            }
                            continue;
                        }
                        let response = handle_public_request(&state, request, compatibility_mode).await;
                        if socket.send(Message::Text(response.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Message::Binary(_) => {
                        let _ = socket.send(Message::Close(Some(CloseFrame {
                            code: close_code::UNSUPPORTED,
                            reason: "binary messages are not supported".into(),
                        }))).await;
                        break;
                    }
                    Message::Ping(payload) => {
                        if socket.send(Message::Pong(payload)).await.is_err() { break; }
                    }
                    Message::Pong(_) => {}
                    Message::Close(_) => break,
                }
            }
            command = command_rx.recv() => {
                match command {
                    Some(ConnectionCommand::Ping(reply)) => {
                        if let Some(previous) = pending_ping.replace(reply) {
                            let _ = previous.send(false);
                        }
                        if socket.send(Message::Text(json!({"type":"ping_client"}).to_string().into())).await.is_err() {
                            if let Some(reply) = pending_ping.take() { let _ = reply.send(false); }
                            break;
                        }
                    }
                    Some(ConnectionCommand::Close) | None => {
                        let _ = socket.send(Message::Close(None)).await;
                        break;
                    }
                }
            }
        }
    }
    if let Some(reply) = pending_ping {
        let _ = reply.send(false);
    }
    state.connections.lock().await.remove(&id);
}

async fn handle_public_request(
    state: &SharedState,
    request: Result<PublicRequest, ProtocolError>,
    compatibility_mode: bool,
) -> Value {
    match request {
        Err(ProtocolError::InvalidJson | ProtocolError::InvalidMessage) => invalid_json_response(),
        Ok(PublicRequest::Unknown(original)) => default_response(original),
        Ok(PublicRequest::PingClientReturn { .. }) => Value::Null,
        Ok(PublicRequest::FetchMaterialConfig) => {
            let panel = state.panel.read().await;
            material_config_response(&panel.config, panel.condition_type)
        }
        Ok(PublicRequest::FetchTask) => fetch_task(state, compatibility_mode).await,
        Ok(PublicRequest::SendModel(request)) => accept_asset(state, request).await,
    }
}

async fn fetch_task(state: &SharedState, compatibility_mode: bool) -> Value {
    let store = state.store.clone();
    let lease = state.service_config.lease_duration.as_secs();
    let timeout = state.service_config.task_timeout.as_secs();
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().map_err(|_| ())?;
        let record = store.lease_next(now(), lease, timeout).map_err(|_| ())?;
        let Some(record) = record else {
            return Ok::<Option<(String, String)>, ()>(None);
        };
        let payload = store.task_payload(&record.sid).map_err(|_| ())?.ok_or(())?;
        Ok(Some((record.sid, payload)))
    })
    .await;
    let response = match result {
        Ok(Ok(Some((sid, payload)))) => serde_json::from_str(&payload)
            .map_err(|_| ProtocolError::InvalidMessage)
            .and_then(|task| task_response(&sid, task, compatibility_mode))
            .unwrap_or_else(|_| request_failed_response("fetch_task", Some(&sid))),
        Ok(Ok(None)) => no_task_response(),
        _ => request_failed_response("fetch_task", None),
    };
    update_status_projections(state, state.public_port).await;
    response
}

async fn accept_asset(state: &SharedState, request: bridge_protocol::SendModelRequest) -> Value {
    let response_sid = request.sid.clone();
    let AssetFiles::Valid(files) = request.files else {
        return send_model_response(response_sid.as_deref(), false);
    };
    let store = state.store.clone();
    let location = request.location;
    let work_sid = response_sid.clone();
    let result =
        tokio::task::spawn_blocking(move || persist_asset(store, work_sid, files, location)).await;
    let response = match result {
        Ok((sid, true)) => send_model_response(sid.as_deref(), true),
        Ok((sid, false)) => send_model_response(sid.as_deref(), false),
        Err(_) => send_model_response(response_sid.as_deref(), false),
    };
    update_status_projections(state, state.public_port).await;
    response
}

fn persist_asset(
    store: Arc<Mutex<Store>>,
    sid: Option<String>,
    files: Vec<FilePayload>,
    location: [f64; 3],
) -> (Option<String>, bool) {
    let incoming = files
        .iter()
        .map(|file| IncomingFile {
            filename: file.filename.as_deref(),
            format: &file.format,
            content: &file.content,
            md5: file.md5.as_deref(),
        })
        .collect::<Vec<_>>();
    let accepted = store.lock().is_ok_and(|mut store| {
        if let Some(sid) = sid.as_deref() {
            store
                .publish_task_result_or_enqueue_stale(sid, &incoming, location, now())
                .is_ok()
        } else {
            store.enqueue_inbox(&incoming, location, now()).is_ok()
        }
    });
    (sid, accepted)
}

async fn control_command(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(command): Json<ControlCommand>,
) -> Response {
    if !authorized(&headers, &state.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let is_shutdown = matches!(&command, ControlCommand::Shutdown);
    let response = match command {
        ControlCommand::Health => control_health(&state).await,
        ControlCommand::Shutdown => {
            let _ = state.shutdown.send(true);
            json!({"ok":true})
        }
        ControlCommand::OpenRodin => {
            let browser_live = wake_browser(&state).await;
            json!({"ok":true,"browser_live":browser_live})
        }
        ControlCommand::Status => control_status(&state).await,
        ControlCommand::BeginImport => import_command(&state, ImportAction::Begin).await,
        ControlCommand::AckImport => import_command(&state, ImportAction::Acknowledge).await,
        ControlCommand::FailImport => import_command(&state, ImportAction::Fail).await,
        ControlCommand::Diagnose {
            host_version,
            host_os,
            session,
        } => diagnose(&state, host_version, host_os, session).await,
        ControlCommand::SyncConfig {
            config,
            condition_type,
        } => sync_config(&state, config, &condition_type).await,
        ControlCommand::SubmitTask { sid, task } => submit_task(&state, sid, task).await,
        ControlCommand::SubmitSnapshot {
            sid,
            snapshot,
            replace_active,
        } => submit_snapshot(&state, sid, snapshot, replace_active).await,
        ControlCommand::RetryCurrent { sid } => retry_current(&state, sid).await,
        ControlCommand::Cancel => cancel_current(&state).await,
        ControlCommand::Clear => clear_current(&state).await,
        ControlCommand::Preview { input, output } => {
            let result = tokio::task::spawn_blocking(move || {
                generate_preview(Path::new(&input), Path::new(&output))
            })
            .await;
            json!({"ok":matches!(result, Ok(Ok(())))})
        }
        ControlCommand::Maintain => run_maintenance(&state).await,
    };
    if !is_shutdown {
        update_status_projections(&state, state.public_port).await;
    }
    Json(response).into_response()
}

async fn control_health(state: &SharedState) -> Value {
    let store = state.store.clone();
    let stats =
        tokio::task::spawn_blocking(move || store.lock().map_err(|_| ())?.stats().map_err(|_| ()))
            .await;
    match stats {
        Ok(Ok(stats)) => json!({
            "ok": true,
            "build_id": BUILD_ID,
            "connections": state.connections.lock().await.len(),
            "tasks": stats.tasks,
            "active_tasks": stats.active_tasks,
            "inbox_items": stats.inbox_items,
            "ready_inbox_items": stats.ready_inbox_items,
        }),
        _ => json!({"ok":false,"error":"storage_unavailable"}),
    }
}

async fn control_status(state: &SharedState) -> Value {
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        let store = store.lock().map_err(|_| ())?;
        let stats = store.stats().map_err(|_| ())?;
        let task = visible_task(&store).map_err(|_| ())?;
        let importable = store.has_importable_asset().map_err(|_| ())?;
        Ok::<_, ()>((stats, task, importable))
    })
    .await;
    match result {
        Ok(Ok((stats, task, importable))) => json!({
            "ok":true,
            "task_status":task.as_ref().map_or("idle", |task| task.state_name()),
            "task_sid":task.as_ref().map(|task| task.sid.as_str()),
            "inbox_items":stats.inbox_items,
            "importable":importable,
        }),
        _ => json!({"ok":false,"error":"storage_unavailable"}),
    }
}

#[derive(Clone, Copy)]
enum ImportAction {
    Begin,
    Acknowledge,
    Fail,
}

async fn import_command(state: &SharedState, action: ImportAction) -> Value {
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().map_err(|_| ())?;
        match action {
            ImportAction::Begin => store.begin_import(now()).map_err(|_| ()),
            ImportAction::Acknowledge => store
                .acknowledge_current_import(now())
                .map(Some)
                .map_err(|_| ()),
            ImportAction::Fail => store.fail_current_import(now()).map(Some).map_err(|_| ()),
        }
    })
    .await;
    match result {
        Ok(Ok(Some(record))) => import_response(record),
        Ok(Ok(None)) => json!({"ok":false,"error":"no_importable_asset"}),
        _ => json!({"ok":false,"error":"import_state_rejected"}),
    }
}

fn import_response(record: ImportRecord) -> Value {
    let (source, owner) = match record.owner {
        ImportOwner::Inbox { asset_id } => ("inbox", asset_id.to_string()),
        ImportOwner::Generated { sid } => ("generated", sid),
    };
    json!({
        "ok":true,
        "source":source,
        "owner":owner,
        "model":record.model_filename,
        "texture":record.texture_filename,
    })
}

async fn diagnose(
    state: &SharedState,
    host_version: Option<String>,
    host_os: Option<String>,
    session: Option<String>,
) -> Value {
    let connections = state.connections.lock().await.len();
    let store = state.store.clone();
    let root = state.service_config.session_root.clone();
    let public_port = state.public_port;
    let revision = state.projection_revision.fetch_add(1, Ordering::Relaxed);
    let result = tokio::task::spawn_blocking(move || {
        let store = store.lock().map_err(|_| ())?;
        let stats = store.stats().map_err(|_| ())?;
        let task_status = store
            .current_task()
            .map_err(|_| ())?
            .map_or("idle", |task| task.state_name());
        let executable_readable = std::env::current_exe().is_ok_and(|path| path.is_file());
        let output_directory_writable = output_directory_is_writable(&root);
        let host_version = diagnostic_value(host_version.as_deref());
        let host_os = diagnostic_value(host_os.as_deref());
        let session_hash = session
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(hash_diagnostic_value)
            .unwrap_or_else(|| "unavailable".to_owned());
        let body = format!(
            "plugin_version=0.0.0\nsidecar_build_id={BUILD_ID}\nschema_version={SCHEMA_VERSION}\n\
             host_version={host_version}\nhost_os={host_os}\nhost_arch={}\nsession_hash={session_hash}\n\
             public_port={public_port}\nconnections={connections}\ntask_status={task_status}\n\
             inbox_items={}\ninstall_resources_readable={}\noutput_directory_writable={}\n\
             signature_status=not_checked_development_build\nrecent_error=none\n",
            std::env::consts::ARCH,
            stats.inbox_items,
            u8::from(executable_readable),
            u8::from(output_directory_writable),
        );
        write_projection(&root, "diagnostics.txt", &body, revision).map_err(|_| ())
    })
    .await;
    json!({"ok":matches!(result, Ok(Ok(())))})
}

fn diagnostic_value(value: Option<&str>) -> String {
    value
        .unwrap_or("unavailable")
        .chars()
        .filter(|character| character.is_ascii_graphic() && !matches!(character, '=' | '\\'))
        .take(64)
        .collect::<String>()
}

fn hash_diagnostic_value(value: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

async fn update_status_projections(state: &SharedState, public_port: u16) {
    let _projection_guard = state.projection_lock.lock().await;
    let connections = state.connections.lock().await.len();
    let revision = state.projection_revision.fetch_add(1, Ordering::Relaxed);
    let root = state.service_config.session_root.clone();
    let store = state.store.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let store = store.lock().map_err(|_| ())?;
        let task = visible_task(&store).map_err(|_| ())?;
        let current_import = store.has_current_import().map_err(|_| ())?;
        let importable = store.has_importable_asset().map_err(|_| ())?;
        let bridge = format!(
            "status=ready\nbuild_id={BUILD_ID}\npublic_port={public_port}\nconnections={connections}\nrevision={revision}\n"
        );
        let (task_status, sid, detail) = task.as_ref().map_or(
            ("idle", "", "No active generation task"),
            |task| {
                let detail = match task.state_name() {
                    "pending" => "Waiting for Rodin webpage",
                    "processing" => "Rodin webpage is processing",
                    "result_ready" => "Generated result is ready",
                    "importing" => "Generated result import is locked",
                    "imported" => "Generated result was imported",
                    "failed" => "Generation failed; Retry uses the saved input snapshot",
                    "skipped" => "Generation was cancelled; Retry uses the saved input snapshot",
                    "expired" => "Generation expired; Retry uses the saved input snapshot",
                    _ => "Task state updated",
                };
                (task.state_name(), task.sid.as_str(), detail)
            },
        );
        let task_body = format!(
            "status={task_status}\nsid={sid}\ndetail={detail}\nrevision={revision}\n"
        );
        let import_status = if current_import {
            "importing"
        } else if importable {
            "available"
        } else {
            "none"
        };
        let import_body = format!(
            "status={import_status}\npriority=web_inbox_then_generated\nrevision={revision}\n"
        );
        let current_sid = format!("sid={sid}\nrevision={revision}\n");
        let summary = format!(
            "bridge=ready\ntask={task_status}\nsid={sid}\nimport={import_status}\n\
             priority=web_inbox_then_generated\ndetail={detail}\nrevision={revision}\n"
        );
        write_projection(&root, "bridge.txt", &bridge, revision).map_err(|_| ())?;
        write_projection(&root, "task.txt", &task_body, revision).map_err(|_| ())?;
        write_projection(&root, "import.txt", &import_body, revision).map_err(|_| ())?;
        write_projection(&root, "current_sid.txt", &current_sid, revision).map_err(|_| ())?;
        write_projection(&root, "summary.txt", &summary, revision).map_err(|_| ())?;
        let import_ready = root.join("host").join("status").join("import.ready");
        if current_import {
            write_projection(&root, "import.ready", "ready=1\n", revision).map_err(|_| ())?;
        } else if import_ready.exists() {
            fs::remove_file(import_ready).map_err(|_| ())?;
        }
        Ok::<(), ()>(())
    })
    .await;
}

fn visible_task(store: &Store) -> bridge_storage::Result<Option<bridge_storage::TaskRecord>> {
    match store.current_task()? {
        Some(task) => Ok(Some(task)),
        None => store.latest_task(),
    }
}

fn output_directory_is_writable(root: &Path) -> bool {
    let status_root = root.join("host").join("status");
    if fs::create_dir_all(&status_root).is_err() {
        return false;
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let probe = status_root.join(format!(".write-probe-{}-{nonce}", std::process::id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        file.write_all(b"probe")?;
        file.sync_all()?;
        drop(file);
        fs::remove_file(&probe)
    })();
    if result.is_err() {
        let _ = fs::remove_file(probe);
    }
    result.is_ok()
}

fn write_projection(root: &Path, name: &str, body: &str, revision: u64) -> std::io::Result<()> {
    let status_root = root.join("host").join("status");
    fs::create_dir_all(&status_root)?;
    let target = status_root.join(name);
    let temporary = status_root.join(format!(".{name}.{revision}.tmp"));
    let mut file = fs::File::create(&temporary)?;
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    drop(file);
    if target.exists() {
        fs::remove_file(&target)?;
    }
    fs::rename(temporary, target)
}

async fn sync_config(state: &SharedState, config: Value, condition_type: &str) -> Value {
    let Some(panel) = panel_from_wire(&config, condition_type) else {
        return json!({"ok":false,"error":"invalid_panel_config"});
    };
    let mut current = state.panel.write().await;
    current.config = panel.config;
    current.condition_type = panel.condition_type;
    json!({"ok":true})
}

async fn submit_snapshot(
    state: &SharedState,
    sid: String,
    snapshot: String,
    replace_active: bool,
) -> Value {
    if !valid_snapshot_sid(&sid) || snapshot != format!("host-task-{sid}.json") {
        return json!({"ok":false,"error":"invalid_task_snapshot"});
    }
    let path = state
        .service_config
        .session_root
        .join("staging")
        .join(snapshot);
    let bytes = tokio::task::spawn_blocking(move || {
        let metadata = fs::symlink_metadata(&path).map_err(|_| ())?;
        if !metadata.file_type().is_file()
            || metadata.len() == 0
            || metadata.len() > MAX_TASK_SNAPSHOT_BYTES as u64
        {
            return Err(());
        }
        let result = (|| {
            let file = fs::File::open(&path).map_err(|_| ())?;
            let mut bytes = Vec::with_capacity(metadata.len() as usize);
            file.take(MAX_TASK_SNAPSHOT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| ())?;
            if bytes.len() > MAX_TASK_SNAPSHOT_BYTES {
                return Err(());
            }
            Ok(bytes)
        })();
        let _ = fs::remove_file(path);
        result
    })
    .await;
    let Ok(Ok(bytes)) = bytes else {
        return json!({"ok":false,"error":"invalid_task_snapshot"});
    };
    let Ok(task) = serde_json::from_slice::<Value>(&bytes) else {
        return json!({"ok":false,"error":"invalid_task_snapshot"});
    };
    drop(bytes);
    if !valid_host_task(&sid, &task) {
        return json!({"ok":false,"error":"invalid_task"});
    }
    let Some(panel) = panel_from_wire(
        &task["config"],
        task.get("type").and_then(Value::as_str).unwrap_or_default(),
    ) else {
        return json!({"ok":false,"error":"invalid_task"});
    };
    submit_task_with_config(
        state,
        sid,
        task,
        panel.config,
        panel.condition_type,
        replace_active,
    )
    .await
}

async fn submit_task(state: &SharedState, sid: String, task: Value) -> Value {
    if !valid_task(&sid, &task) {
        return json!({"ok":false,"error":"invalid_task"});
    }
    let condition_type = match task.get("type").and_then(Value::as_str) {
        Some("bbox") => ConditionType::Bbox,
        Some("voxel") => ConditionType::Voxel,
        Some("pointCloud") => ConditionType::PointCloud,
        _ => ConditionType::Image,
    };
    submit_task_with_config(
        state,
        sid,
        task,
        TaskConfig::default(),
        condition_type,
        false,
    )
    .await
}

async fn submit_task_with_config(
    state: &SharedState,
    sid: String,
    task: Value,
    config: TaskConfig,
    condition_type: ConditionType,
    replace_active: bool,
) -> Value {
    let payload = match serde_json::to_string(&task) {
        Ok(payload) => payload,
        Err(_) => return json!({"ok":false,"error":"invalid_task"}),
    };
    let store = state.store.clone();
    let sid_for_store = sid.clone();
    let config_for_store = config.clone();
    let created = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().map_err(|_| ())?;
        let result = if replace_active {
            store.create_task_replacing_active_with_payload(
                &sid_for_store,
                condition_type,
                &config_for_store,
                &payload,
                now(),
            )
        } else {
            store.create_task_with_payload(
                &sid_for_store,
                condition_type,
                &config_for_store,
                &payload,
                now(),
            )
        };
        result.map_err(|_| ())
    })
    .await;
    if !matches!(created, Ok(Ok(()))) {
        return json!({"ok":false,"error":"task_rejected"});
    }
    let mut panel = state.panel.write().await;
    panel.config = config;
    panel.condition_type = condition_type;
    drop(panel);
    let live = wake_browser(state).await;
    json!({"ok":true,"sid":sid,"browser_live":live})
}

async fn retry_current(state: &SharedState, sid: String) -> Value {
    if !valid_snapshot_sid(&sid) {
        return json!({"ok":false,"error":"task_not_retryable"});
    }
    let store = state.store.clone();
    let sid_for_store = sid.clone();
    let created = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().map_err(|_| ())?;
        let source = store.latest_task().map_err(|_| ())?.ok_or(())?;
        if !source.state.is_terminal() {
            return Err(());
        }
        let config = store.task_config(&source.sid).map_err(|_| ())?.ok_or(())?;
        let condition_type = store
            .task_condition_type(&source.sid)
            .map_err(|_| ())?
            .ok_or(())?;
        let payload = store.task_payload(&source.sid).map_err(|_| ())?.ok_or(())?;
        let mut task = serde_json::from_str::<Value>(&payload).map_err(|_| ())?;
        let object = task.as_object_mut().ok_or(())?;
        object.insert("id".to_owned(), Value::String(sid_for_store.clone()));
        if !valid_host_task(&sid_for_store, &task) {
            return Err(());
        }
        let payload = serde_json::to_string(&task).map_err(|_| ())?;
        store
            .create_task_with_payload(&sid_for_store, condition_type, &config, &payload, now())
            .map_err(|_| ())
    })
    .await;
    if !matches!(created, Ok(Ok(()))) {
        return json!({"ok":false,"error":"task_not_retryable"});
    }
    let live = wake_browser(state).await;
    json!({"ok":true,"sid":sid,"browser_live":live})
}

async fn cancel_current(state: &SharedState) -> Value {
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store
            .lock()
            .map_err(|_| bridge_storage::StorageError::CorruptDatabaseValue)?;
        let task = store
            .current_task()?
            .ok_or(bridge_storage::StorageError::UnknownTask)?;
        if task.state == TaskState::Importing {
            return Err(bridge_storage::StorageError::InvalidTaskState);
        }
        store.skip_task(&task.sid, now())
    })
    .await;
    json!({"ok":matches!(result, Ok(Ok(())))})
}

async fn clear_current(state: &SharedState) -> Value {
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store
            .lock()
            .map_err(|_| bridge_storage::StorageError::CorruptDatabaseValue)?;
        let task = visible_task(&store)?.ok_or(bridge_storage::StorageError::UnknownTask)?;
        store.clear_task(&task.sid, now())
    })
    .await;
    json!({"ok":matches!(result, Ok(Ok(())))})
}

fn valid_task(sid: &str, task: &Value) -> bool {
    let Some(task) = task.as_object() else {
        return false;
    };
    task.len() == 6
        && task.get("id").and_then(Value::as_str) == Some(sid)
        && task.get("type").and_then(Value::as_str).is_some()
        && task.get("prompt").and_then(Value::as_str).is_some()
        && task.get("config").and_then(Value::as_object).is_some()
        && task.get("image").and_then(Value::as_array).is_some()
        && task.get("condition").and_then(Value::as_object).is_some()
}

fn valid_host_task(sid: &str, task: &Value) -> bool {
    if !valid_task(sid, task) {
        return false;
    }
    let Some(task_type) = task.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(task_type, "image" | "bbox" | "voxel" | "pointCloud") {
        return false;
    }
    let Some(images) = task.get("image").and_then(Value::as_array) else {
        return false;
    };
    let Some(config) = task.get("config").and_then(Value::as_object) else {
        return false;
    };
    let text_to = config.get("textTo").and_then(Value::as_bool) == Some(true);
    let text = config
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let prompt = task
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if images
        .iter()
        .any(|image| !valid_embedded_input(image, false))
    {
        return false;
    }
    if text_to {
        if !images.is_empty() || text.trim().is_empty() || prompt.trim() != text.trim() {
            return false;
        }
    } else if images.is_empty() || images.len() > 8 {
        return false;
    }
    let condition = task.get("condition").and_then(Value::as_object);
    task_type == "image" && condition.is_some_and(serde_json::Map::is_empty)
        || task_type != "image"
            && condition.is_some_and(|condition| {
                valid_embedded_input(&Value::Object(condition.clone()), true)
            })
}

fn valid_snapshot_sid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

async fn wake_browser(state: &SharedState) -> bool {
    let candidate = state
        .connections
        .lock()
        .await
        .iter()
        .max_by_key(|(_, connection)| connection.last_activity)
        .map(|(id, connection)| (*id, connection.sender.clone()));
    if let Some((id, sender)) = candidate {
        let (reply, receiver) = oneshot::channel();
        if sender.send(ConnectionCommand::Ping(reply)).await.is_ok()
            && matches!(
                tokio::time::timeout(state.service_config.ping_timeout, receiver).await,
                Ok(Ok(true))
            )
        {
            return true;
        }
        state.connections.lock().await.remove(&id);
        let _ = sender.send(ConnectionCommand::Close).await;
    }
    if let Some(url) = state.service_config.rodin_url.clone() {
        let _ = tokio::task::spawn_blocking(move || crate::platform::open_url(&url)).await;
    }
    false
}

async fn run_maintenance(state: &SharedState) -> Value {
    let store = state.store.clone();
    let policy = state.service_config.retention;
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().map_err(|_| ())?;
        let report = store.run_retention(now(), policy).map_err(|_| ())?;
        store.checkpoint().map_err(|_| ())?;
        Ok::<_, ()>(report)
    })
    .await;
    match result {
        Ok(Ok(report)) => json!({
            "ok":true,
            "inbox_assets_removed":report.inbox_assets_removed,
            "terminal_tasks_removed":report.terminal_tasks_removed,
            "audit_entries_removed":report.audit_entries_removed,
        }),
        _ => json!({"ok":false,"error":"maintenance_failed"}),
    }
}

async fn maintenance_loop(state: SharedState) {
    let mut shutdown = state.shutdown.subscribe();
    let mut interval = tokio::time::interval(state.service_config.maintenance_interval);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => { let _ = run_maintenance(&state).await; }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() { break; }
            }
        }
    }
}

async fn host_monitor(state: SharedState, host_pid: u32) {
    let mut shutdown = state.shutdown.subscribe();
    loop {
        if !process_exists(host_pid) {
            tokio::time::sleep(state.service_config.host_exit_grace).await;
            let _ = state.shutdown.send(true);
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() { break; }
            }
        }
    }
}

#[must_use]
pub fn process_exists(process_id: u32) -> bool {
    let mut system = System::new();
    let pid = Pid::from_u32(process_id);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).is_some()
}

#[must_use]
pub fn detect_zbrush_ancestor(process_id: u32) -> Option<u32> {
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let mut current = Pid::from_u32(process_id);
    for _ in 0..8 {
        let process = system.process(current)?;
        let parent = process.parent()?;
        let parent_process = system.process(parent)?;
        let name = parent_process.name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("zbrush") {
            return Some(parent.as_u32());
        }
        current = parent;
    }
    None
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|candidate| constant_time_equal(candidate.as_bytes(), token.as_bytes()))
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

fn validate_token(token: &str) -> ServiceResult<()> {
    if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ServiceError::Configuration(
            "control token must be 128-bit hex",
        ));
    }
    Ok(())
}

pub fn generate_token() -> ServiceResult<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ServiceError::Random)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn read_descriptor(root: &Path) -> ServiceResult<BridgeDescriptor> {
    let bytes = fs::read(root.join(DESCRIPTOR_NAME))?;
    if bytes.len() > 64 * 1024 {
        return Err(ServiceError::InvalidDescriptor);
    }
    serde_json::from_slice(&bytes).map_err(|_| ServiceError::InvalidDescriptor)
}

fn write_descriptor(root: &Path, descriptor: &BridgeDescriptor) -> ServiceResult<()> {
    let path = root.join(DESCRIPTOR_NAME);
    let temporary = root.join("bridge.json.tmp");
    let bytes = serde_json::to_vec(descriptor).map_err(|_| ServiceError::InvalidDescriptor)?;
    let mut file = fs::File::create(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    fs::rename(temporary, path)?;
    Ok(())
}

fn remove_own_descriptor(root: &Path, descriptor: &BridgeDescriptor) {
    if read_descriptor(root).is_ok_and(|current| current == *descriptor) {
        let _ = fs::remove_file(root.join(DESCRIPTOR_NAME));
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_has_exactly_128_random_bits_in_hex() {
        let first = generate_token().expect("generate token");
        let second = generate_token().expect("generate token");
        assert_eq!(first.len(), 32);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn task_validation_requires_frozen_top_level_shape_and_matching_sid() {
        let valid = json!({
            "type":"image","id":"sid","prompt":"","config":{},"image":[],"condition":{}
        });
        assert!(valid_task("sid", &valid));
        assert!(!valid_task("other", &valid));
        assert!(!valid_task("sid", &json!({"id":"sid"})));
        let mut extended = valid;
        extended["unexpected"] = Value::Bool(true);
        assert!(!valid_task("sid", &extended));
    }

    #[test]
    fn host_text_task_requires_matching_prompt_fields() {
        let mut task = json!({
            "type":"image",
            "id":"sid",
            "prompt":"",
            "config":{"textTo":true,"text":"bronze mask"},
            "image":[],
            "condition":{}
        });
        assert!(!valid_host_task("sid", &task));

        task["prompt"] = json!("bronze mask");
        assert!(valid_host_task("sid", &task));
    }

    #[test]
    fn authorization_comparison_rejects_length_and_content_changes() {
        assert!(constant_time_equal(b"abc", b"abc"));
        assert!(!constant_time_equal(b"abc", b"abd"));
        assert!(!constant_time_equal(b"abc", b"ab"));
    }
}
