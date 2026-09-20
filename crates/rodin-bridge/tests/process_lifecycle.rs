use std::ffi::OsString;
use std::fs;
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bridge_service::{generate_token, read_descriptor, send_control, BridgeDescriptor, BUILD_ID};
use bridge_storage::Store;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

#[cfg(windows)]
#[test]
fn windows_binary_uses_the_gui_subsystem() {
    let image = fs::read(binary()).expect("read rodin-bridge executable");
    let pe_offset = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&image[pe_offset..pe_offset + 4], b"PE\0\0");
    let optional_header = pe_offset + 4 + 20;
    let subsystem = u16::from_le_bytes(
        image[optional_header + 68..optional_header + 70]
            .try_into()
            .unwrap(),
    );
    assert_eq!(
        subsystem, 2,
        "Windows GUI subsystem prevents console flashes"
    );
}

static PROCESS_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn process_test_guard() -> tokio::sync::MutexGuard<'static, ()> {
    PROCESS_TEST_LOCK.lock().await
}

struct TestRoot(PathBuf);

impl TestRoot {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rodin-process-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("create test root");
        Self(root)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rodin-bridge"))
}

fn spawn_daemon(root: &Path) -> Child {
    let token_path = root.join(format!("test-start-{}.token", std::process::id()));
    fs::write(&token_path, generate_token().expect("generate token")).expect("write token");
    Command::new(binary())
        .arg("--root")
        .arg(root)
        .arg("--no-open-browser")
        .arg("daemon")
        .arg(token_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon")
}

async fn run_ensure(root: PathBuf) -> std::process::ExitStatus {
    run_cli(root, &["ensure"]).await
}

async fn run_cli(root: PathBuf, arguments: &[&str]) -> std::process::ExitStatus {
    run_cli_binary(binary(), root, arguments).await
}

async fn run_cli_binary(
    executable: PathBuf,
    root: PathBuf,
    arguments: &[&str],
) -> std::process::ExitStatus {
    let mut owned = vec![OsString::from("--root"), root.into_os_string()];
    owned.extend(arguments.iter().map(OsString::from));
    run_binary(executable, owned).await
}

async fn run_binary(executable: PathBuf, arguments: Vec<OsString>) -> std::process::ExitStatus {
    tokio::time::timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || {
            let mut command = Command::new(executable);
            command.args(arguments);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("run CLI")
        }),
    )
    .await
    .expect("ensure timeout")
    .expect("join ensure")
}

fn directory_snapshot(root: &Path) -> Vec<(PathBuf, u64)> {
    fn visit(root: &Path, current: &Path, output: &mut Vec<(PathBuf, u64)>) {
        let mut entries = fs::read_dir(current)
            .expect("read install directory")
            .map(|entry| entry.expect("install entry"))
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, output);
            } else {
                output.push((
                    path.strip_prefix(root)
                        .expect("relative install path")
                        .to_owned(),
                    entry.metadata().expect("install metadata").len(),
                ));
            }
        }
    }
    let mut output = Vec::new();
    visit(root, root, &mut output);
    output
}

async fn wait_process_exit(process_id: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !bridge_service::process_exists(process_id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("daemon process did not exit")
}

async fn wait_descriptor(root: &Path, previous_pid: Option<u32>) -> BridgeDescriptor {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(descriptor) = read_descriptor(root) {
            if previous_pid != Some(descriptor.pid) {
                return descriptor;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("daemon descriptor timeout")
}

async fn connect(
    descriptor: &BridgeDescriptor,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut request = format!("ws://127.0.0.1:{}/", descriptor.public_port)
        .into_client_request()
        .expect("request");
    request
        .headers_mut()
        .insert("Origin", HeaderValue::from_static("https://hyper3d.ai"));
    tokio_tungstenite::connect_async(request)
        .await
        .expect("connect")
        .0
}

async fn exchange(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    request: Value,
) -> Value {
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .expect("send");
    loop {
        match socket.next().await.expect("response").expect("frame") {
            Message::Text(text) => return serde_json::from_str(&text).expect("JSON"),
            Message::Ping(data) => socket.send(Message::Pong(data)).await.expect("pong"),
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

fn model(sid: Option<&str>, name: &str) -> Value {
    let mut data = json!({
        "files":[{
            "filename":name,
            "format":"obj",
            "length":0,
            "md5":"21f87ce8303148c18a02f5c8ff9835d1",
            "content":"data:model/obj;base64,byBmaXh0dXJlCg=="
        }]
    });
    if let Some(sid) = sid {
        data["sid"] = Value::String(sid.to_owned());
    }
    json!({"type":"send_model","data":data})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_kill_and_restart_preserve_task_result_and_inbox_fifo() {
    let _guard = process_test_guard().await;
    let root = TestRoot::new("kill-restart");
    let mut first = spawn_daemon(&root.0);
    let first_descriptor = wait_descriptor(&root.0, None).await;
    let task = json!({
        "type":"image","id":"restart-task","prompt":"","config":{"type":"Manual"},
        "image":[],"condition":{}
    });
    send_control(
        &first_descriptor,
        &json!({"command":"submit_task","sid":"restart-task","task":task}),
        Duration::from_secs(2),
    )
    .await
    .expect("submit task");
    let mut socket = connect(&first_descriptor).await;
    assert_eq!(
        exchange(&mut socket, json!({"type":"fetch_task"})).await["sid"],
        "restart-task"
    );
    assert_eq!(
        exchange(&mut socket, model(None, "first.obj")).await["data"],
        "OK"
    );
    assert_eq!(
        exchange(&mut socket, model(None, "second.obj")).await["data"],
        "OK"
    );
    drop(socket);

    first.kill().expect("force kill first daemon");
    first.wait().expect("wait first daemon");
    let mut second = spawn_daemon(&root.0);
    let second_descriptor = wait_descriptor(&root.0, Some(first_descriptor.pid)).await;
    let mut socket = connect(&second_descriptor).await;
    assert_eq!(
        exchange(&mut socket, model(Some("restart-task"), "result.obj")).await,
        json!({"type":"send_model_return","sid":"restart-task","data":"OK"})
    );
    let health = send_control(
        &second_descriptor,
        &json!({"command":"health"}),
        Duration::from_secs(2),
    )
    .await
    .expect("health after restart");
    assert_eq!(health["inbox_items"], 2);
    drop(socket);
    second.kill().expect("force kill second daemon");
    second.wait().expect("wait second daemon");

    let store = Store::open(&root.0, u64::MAX / 4).expect("open recovered store");
    let inbox = store.inbox().expect("read inbox FIFO");
    assert_eq!(inbox.len(), 2);
    assert_eq!((inbox[0].sequence, inbox[1].sequence), (1, 2));
    assert_eq!(
        store
            .task("restart-task")
            .expect("read task")
            .expect("task")
            .state,
        bridge_domain::TaskState::ResultReady
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ensure_reuses_matching_build_and_gracefully_replaces_mismatch() {
    let _guard = process_test_guard().await;
    let root = TestRoot::new("ensure");
    assert!(run_ensure(root.0.clone()).await.success());
    let first = wait_descriptor(&root.0, None).await;
    assert_eq!(first.build_id, BUILD_ID);
    assert!(run_ensure(root.0.clone()).await.success());
    assert_eq!(
        read_descriptor(&root.0).expect("reused descriptor").pid,
        first.pid
    );

    let mut changed = first.clone();
    changed.build_id = "older-build".to_owned();
    fs::write(
        root.0.join("bridge.json"),
        serde_json::to_vec(&changed).expect("serialize descriptor"),
    )
    .expect("rewrite descriptor build ID");
    assert!(run_ensure(root.0.clone()).await.success());
    let replaced = wait_descriptor(&root.0, Some(first.pid)).await;
    assert_ne!(replaced.pid, first.pid);
    assert_eq!(replaced.build_id, BUILD_ID);
    send_control(
        &replaced,
        &json!({"command":"shutdown"}),
        Duration::from_secs(2),
    )
    .await
    .expect("shutdown replacement");
    wait_process_exit(replaced.pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ensure_reclaims_idle_sibling_before_binding_public_port() {
    let _guard = process_test_guard().await;
    let parent = TestRoot::new("sibling-parent");
    let old_root = parent.0.join("old-session");
    let new_root = parent.0.join("new-session");
    fs::create_dir_all(&old_root).expect("create old session");
    fs::create_dir_all(&new_root).expect("create new session");

    assert!(run_ensure(old_root.clone()).await.success());
    let old = wait_descriptor(&old_root, None).await;
    assert!(fs::read_to_string(old_root.join("host/status/task.txt"))
        .expect("old task projection")
        .contains("status=idle"));

    assert!(run_ensure(new_root.clone()).await.success());
    let current = wait_descriptor(&new_root, None).await;
    assert_ne!(current.pid, old.pid);
    assert_eq!(current.public_port, old.public_port);
    wait_process_exit(old.pid).await;

    send_control(
        &current,
        &json!({"command":"shutdown"}),
        Duration::from_secs(2),
    )
    .await
    .expect("shutdown current daemon");
    wait_process_exit(current.pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_command_restarts_a_killed_daemon_and_writes_host_projections() {
    let _guard = process_test_guard().await;
    let root = TestRoot::new("status-restart");
    let mut daemon = spawn_daemon(&root.0);
    let killed = wait_descriptor(&root.0, None).await;
    daemon.kill().expect("kill daemon");
    daemon.wait().expect("wait killed daemon");

    assert!(run_cli(
        root.0.clone(),
        &[
            "--host-version",
            "2026.1",
            "--session",
            "test-session",
            "status"
        ]
    )
    .await
    .success());
    let restarted = wait_descriptor(&root.0, Some(killed.pid)).await;
    assert_ne!(restarted.pid, killed.pid);
    assert!(root.0.join("host/status/bridge.txt").is_file());
    assert!(root.0.join("host/status/task.txt").is_file());
    assert!(root.0.join("host/status/import.txt").is_file());
    send_control(
        &restarted,
        &json!({"command":"shutdown"}),
        Duration::from_secs(2),
    )
    .await
    .expect("shutdown restarted daemon");
    wait_process_exit(restarted.pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_host_command_writes_an_actionable_ascii_error_projection() {
    let _guard = process_test_guard().await;
    let root = TestRoot::new("host-error");
    assert!(!run_cli(root.0.clone(), &["begin-import"]).await.success());
    let error = fs::read_to_string(root.0.join("host/status/error.txt")).expect("error projection");
    assert!(error.is_ascii());
    assert!(error.contains("code=command_rejected"));
    assert!(error.contains("action="));
    assert!(run_cli(root.0.clone(), &["status"]).await.success());
    assert_eq!(
        fs::read_to_string(root.0.join("host/status/error.txt"))
            .expect("preserved error projection"),
        error
    );
    let descriptor = read_descriptor(&root.0).expect("daemon descriptor");
    send_control(
        &descriptor,
        &json!({"command":"shutdown"}),
        Duration::from_secs(2),
    )
    .await
    .expect("shutdown daemon");
    wait_process_exit(descriptor.pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn installed_sidecar_keeps_its_install_tree_read_only_during_normal_operation() {
    let _guard = process_test_guard().await;
    let root = TestRoot::new("read-only-install");
    let install_root = root.0.join("install/RodinBridgeData/bin");
    fs::create_dir_all(&install_root).expect("create install tree");
    let installed = install_root.join(binary().file_name().expect("binary file name"));
    fs::copy(binary(), &installed).expect("copy sidecar to install tree");
    let before = directory_snapshot(&root.0.join("install"));
    let session_root = root.0.join("user-output/session");
    assert!(run_cli_binary(installed, session_root.clone(), &["status"])
        .await
        .success());
    let after = directory_snapshot(&root.0.join("install"));
    assert_eq!(after, before);
    let descriptor = read_descriptor(&session_root).expect("daemon descriptor");
    send_control(
        &descriptor,
        &json!({"command":"shutdown"}),
        Duration::from_secs(2),
    )
    .await
    .expect("shutdown installed daemon");
    wait_process_exit(descriptor.pid).await;
    assert_eq!(directory_snapshot(&root.0.join("install")), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modern_session_arguments_derive_the_official_writable_root() {
    let _guard = process_test_guard().await;
    let root = TestRoot::new("modern-derived-root");
    let asset_root = root.0.join("asset-root");
    let zplugs = asset_root.join("ZStartup/ZPlugs64");
    #[cfg(target_os = "macos")]
    let install_root = zplugs.join("RodinBridgeData/bin/RodinBridgeSidecar.app/Contents/MacOS");
    #[cfg(not(target_os = "macos"))]
    let install_root = zplugs.join("RodinBridgeData/bin");
    fs::create_dir_all(&install_root).expect("create standard install tree");
    let installed = install_root.join(binary().file_name().expect("binary file name"));
    fs::copy(binary(), &installed).expect("copy sidecar to standard install tree");
    let before = directory_snapshot(&zplugs);

    let status = run_binary(
        installed,
        vec![
            OsString::from("--host-version"),
            OsString::from("2026.1"),
            OsString::from("--session"),
            OsString::from("modern-session"),
            OsString::from("--no-open-browser"),
            OsString::from("status"),
        ],
    )
    .await;
    assert!(status.success());

    let session_root = asset_root.join("PluginData/RodinBridge/sessions/modern-session");
    let descriptor = read_descriptor(&session_root).expect("derived daemon descriptor");
    assert!(session_root.join("host/status/bridge.txt").is_file());
    assert_eq!(directory_snapshot(&zplugs), before);
    send_control(
        &descriptor,
        &json!({"command":"shutdown"}),
        Duration::from_secs(2),
    )
    .await
    .expect("shutdown derived-root daemon");
    wait_process_exit(descriptor.pid).await;
    assert_eq!(directory_snapshot(&zplugs), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exhausted_production_ports_fail_closed_without_leaking_the_startup_secret() {
    let _guard = process_test_guard().await;
    let reservations = (61_863..=61_872)
        .map(|port| StdTcpListener::bind(("127.0.0.1", port)).expect("reserve production port"))
        .collect::<Vec<_>>();
    let root = TestRoot::new("ports-exhausted");

    assert!(!run_cli(root.0.clone(), &["status"]).await.success());
    assert!(read_descriptor(&root.0).is_err());
    let error = fs::read_to_string(root.0.join("host/status/error.txt"))
        .expect("port exhaustion error projection");
    assert!(error.contains("code=sidecar_start_failed"));
    assert!(error.contains("Rodin ports are available"));
    assert!(!fs::read_dir(&root.0)
        .expect("session root")
        .map(|entry| entry.expect("session entry").file_name())
        .any(|name| name.to_string_lossy().ends_with(".token")));

    drop(reservations);
}
