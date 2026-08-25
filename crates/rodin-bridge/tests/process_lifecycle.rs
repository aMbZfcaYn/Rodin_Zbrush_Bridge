use std::fs;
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
    tokio::time::timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || {
            Command::new(binary())
                .arg("--root")
                .arg(root)
                .arg("ensure")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("run ensure")
        }),
    )
    .await
    .expect("ensure timeout")
    .expect("join ensure")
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
