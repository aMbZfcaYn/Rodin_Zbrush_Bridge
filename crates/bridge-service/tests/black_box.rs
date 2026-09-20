use std::collections::HashSet;
use std::fs;
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bridge_service::{
    generate_token, prepare_host_task, read_descriptor, run_daemon, send_control,
    write_task_snapshot, BridgeDescriptor, ServiceConfig,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const ORIGIN: &str = "https://hyper3d.ai";
type TestSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct TestRoot(PathBuf);

impl TestRoot {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let value = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "rodin-service-{name}-{}-{value}",
            std::process::id()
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

fn test_config(root: &Path) -> ServiceConfig {
    let mut config = ServiceConfig::production(root.to_owned());
    config.public_ports = 0..=0;
    config.allowed_origins = HashSet::from([ORIGIN.to_owned()]);
    config.rodin_url = None;
    config.lease_duration = Duration::from_millis(75);
    config.ping_timeout = Duration::from_millis(250);
    config.maintenance_interval = Duration::from_millis(100);
    config
}

async fn start(root: &Path) -> (BridgeDescriptor, tokio::task::JoinHandle<()>) {
    start_with_config(test_config(root)).await
}

async fn start_with_config(
    config: ServiceConfig,
) -> (BridgeDescriptor, tokio::task::JoinHandle<()>) {
    let root = config.session_root.clone();
    let token = generate_token().expect("generate token");
    let task = tokio::spawn(async move {
        run_daemon(config, token).await.expect("run daemon");
    });
    for _ in 0..200 {
        if let Ok(descriptor) = read_descriptor(&root) {
            if send_control(
                &descriptor,
                &json!({"command":"health"}),
                Duration::from_millis(100),
            )
            .await
            .is_ok()
            {
                return (descriptor, task);
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("daemon did not start")
}

async fn stop(descriptor: &BridgeDescriptor, task: tokio::task::JoinHandle<()>) {
    let response = send_control(
        descriptor,
        &json!({"command":"shutdown"}),
        Duration::from_secs(1),
    )
    .await
    .expect("shutdown request");
    assert_eq!(response["ok"], true);
    task.await.expect("join daemon");
}

async fn connect(descriptor: &BridgeDescriptor, origin: &str) -> TestSocket {
    let mut request = format!("ws://127.0.0.1:{}/ws?id=test", descriptor.public_port)
        .into_client_request()
        .expect("build request");
    request.headers_mut().insert(
        "Origin",
        HeaderValue::from_str(origin).expect("valid origin"),
    );
    tokio_tungstenite::connect_async(request)
        .await
        .expect("connect websocket")
        .0
}

async fn exchange(socket: &mut TestSocket, request: Value) -> Value {
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .expect("send request");
    loop {
        match socket
            .next()
            .await
            .expect("response frame")
            .expect("valid frame")
        {
            Message::Text(text) => return serde_json::from_str(&text).expect("JSON response"),
            Message::Ping(data) => socket.send(Message::Pong(data)).await.expect("send pong"),
            frame => panic!("unexpected response frame: {frame:?}"),
        }
    }
}

async fn expect_connection_rejected(socket: &mut TestSocket) {
    let result = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("server rejection timeout");
    assert!(matches!(
        result,
        None | Some(Err(_)) | Some(Ok(Message::Close(_)))
    ));
}

async fn write_raw(socket: &mut TestSocket, bytes: &[u8]) {
    let MaybeTlsStream::Plain(stream) = socket.get_mut() else {
        panic!("loopback tests must use a plain stream");
    };
    let mut written = 0;
    while written < bytes.len() {
        stream.writable().await.expect("stream writable");
        match stream.try_write(&bytes[written..]) {
            Ok(0) => panic!("raw frame write returned zero"),
            Ok(count) => written += count,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("raw frame write failed: {error}"),
        }
    }
}

fn masked_frame(first_byte: u8, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= 125);
    let mask = [0x12, 0x34, 0x56, 0x78];
    let mut frame = vec![first_byte, 0x80 | payload.len() as u8];
    frame.extend_from_slice(&mask);
    frame.extend(
        payload
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ mask[index % mask.len()]),
    );
    frame
}

fn task(sid: &str, generation_type: &str) -> Value {
    json!({
        "type":"image",
        "id":sid,
        "prompt":"",
        "config":{"type":generation_type},
        "image":[],
        "condition":{}
    })
}

fn model_request(sid: Option<&str>, filename: &str) -> Value {
    let mut data = json!({
        "files":[{
            "filename":filename,
            "format":"obj",
            "length":0,
            "md5":"21f87ce8303148c18a02f5c8ff9835d1",
            "content":"data:model/obj;base64,byBmaXh0dXJlCg=="
        }],
        "location":[0,0,0]
    });
    if let Some(sid) = sid {
        data["sid"] = Value::String(sid.to_owned());
    }
    json!({"type":"send_model","data":data})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frozen_browser_flows_and_public_control_boundary_pass_over_real_loopback() {
    let root = TestRoot::new("flows");
    let (descriptor, daemon) = start(&root.0).await;
    let mut socket = connect(&descriptor, ORIGIN).await;

    assert_eq!(
        exchange(
            &mut socket,
            json!({"type":"send_model","data":{"browser":"Chrome"}})
        )
        .await,
        json!({"type":"send_model_return","sid":null,"data":"Fail"})
    );
    let material = exchange(
        &mut socket,
        json!({"type":"fetch_material_config","data":{}}),
    )
    .await;
    assert_eq!(material["type"], "fetch_material_config_return");
    assert_eq!(material["config"]["model"], "obj");
    assert!(material["config"].get("simReadyOn").is_none());

    let submit_command = json!({
        "command":"submit_task",
        "sid":"black-box-task",
        "task":task("black-box-task","Manual")
    });
    let submit_descriptor = descriptor.clone();
    let submitted = tokio::spawn(async move {
        send_control(&submit_descriptor, &submit_command, Duration::from_secs(1)).await
    });
    let ping = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("ping timeout")
        .expect("ping frame")
        .expect("valid ping");
    assert_eq!(
        ping,
        Message::Text(json!({"type":"ping_client"}).to_string().into())
    );
    socket
        .send(Message::Text(
            json!({"type":"ping_client_return","status":"ok"})
                .to_string()
                .into(),
        ))
        .await
        .expect("ack ping");
    assert_eq!(
        submitted
            .await
            .expect("join submit")
            .expect("submit response")["browser_live"],
        true
    );

    let leased = exchange(&mut socket, json!({"type":"fetch_task"})).await;
    assert_eq!(leased["sid"], "black-box-task");
    assert_eq!(leased["task"]["config"]["type"], "Manual");
    assert_eq!(
        exchange(
            &mut socket,
            model_request(Some("black-box-task"), "RodinResult.obj")
        )
        .await,
        json!({"type":"send_model_return","sid":"black-box-task","data":"OK"})
    );
    assert_eq!(
        exchange(
            &mut socket,
            model_request(Some("unknown-sid"), "unknown.obj")
        )
        .await,
        json!({"type":"send_model_return","sid":"unknown-sid","data":"Fail"})
    );
    assert_eq!(
        exchange(&mut socket, json!({"type":"close_server"})).await,
        json!({"type":"default","data":{"type":"close_server"}})
    );
    for forbidden in ["clear_task", "cancel", "status"] {
        let response = exchange(&mut socket, json!({"type":forbidden})).await;
        assert_eq!(response["type"], "default");
    }
    assert_eq!(
        exchange(&mut socket, model_request(None, "direct-a.obj")).await["data"],
        "OK"
    );
    assert_eq!(
        exchange(&mut socket, model_request(None, "direct-b.obj")).await["data"],
        "OK"
    );

    let mut public_descriptor = descriptor.clone();
    public_descriptor.control_port = descriptor.public_port;
    assert!(send_control(
        &public_descriptor,
        &json!({"command":"shutdown"}),
        Duration::from_millis(500)
    )
    .await
    .is_err());
    let health = send_control(
        &descriptor,
        &json!({"command":"health"}),
        Duration::from_secs(1),
    )
    .await
    .expect("health");
    assert_eq!(health["inbox_items"], 2);
    assert_eq!(health["connections"], 1);
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn origin_is_fail_closed_and_browser_compatibility_is_connection_scoped() {
    let root = TestRoot::new("origin-browser");
    let (descriptor, daemon) = start(&root.0).await;

    let mut bad_request = format!("ws://127.0.0.1:{}/", descriptor.public_port)
        .into_client_request()
        .expect("build request");
    bad_request.headers_mut().insert(
        "Origin",
        HeaderValue::from_static("https://attacker.invalid"),
    );
    let error = tokio_tungstenite::connect_async(bad_request)
        .await
        .expect_err("Origin must fail");
    assert!(error.to_string().contains("403"));

    let mut firefox = connect(&descriptor, ORIGIN).await;
    let mut safari = connect(&descriptor, ORIGIN).await;
    let mut chrome = connect(&descriptor, ORIGIN).await;
    exchange(
        &mut firefox,
        json!({"type":"send_model","data":{"browser":"Firefox"}}),
    )
    .await;
    exchange(
        &mut safari,
        json!({"type":"send_model","data":{"browser":"Safari"}}),
    )
    .await;
    exchange(
        &mut chrome,
        json!({"type":"send_model","data":{"browser":"Chrome"}}),
    )
    .await;
    let submit_command = json!({
        "command":"submit_task",
        "sid":"browser-task",
        "task":task("browser-task","Manual")
    });
    let submit_descriptor = descriptor.clone();
    let submitted = tokio::spawn(async move {
        send_control(&submit_descriptor, &submit_command, Duration::from_secs(1)).await
    });
    let ping = tokio::time::timeout(Duration::from_secs(2), chrome.next())
        .await
        .expect("ping timeout")
        .expect("ping")
        .expect("valid ping");
    assert!(matches!(ping, Message::Text(_)));
    chrome
        .send(Message::Text(
            json!({"type":"ping_client_return","status":"ok"})
                .to_string()
                .into(),
        ))
        .await
        .expect("ack ping");
    submitted.await.expect("join submit").expect("submit task");

    let firefox_task = exchange(&mut firefox, json!({"type":"fetch_task"})).await;
    assert_eq!(firefox_task["task"]["config"]["type"], "OneClick");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let safari_task = exchange(&mut safari, json!({"type":"fetch_task"})).await;
    assert_eq!(safari_task["task"]["config"]["type"], "OneClick");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let chrome_task = exchange(&mut chrome, json!({"type":"fetch_task"})).await;
    assert_eq!(chrome_task["task"]["config"]["type"], "Manual");
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_five_host_input_matrix_roundtrips_without_losing_unicode() {
    let root = TestRoot::new("phase-five-host-matrix");
    let (descriptor, daemon) = start(&root.0).await;
    let request_root = root.0.join("host/request");
    let unicode_root = root
        .0
        .join("input-\u{4e2d}\u{6587}-\u{65e5}\u{672c}\u{8a9e}-cafe\u{301}");
    fs::create_dir_all(&unicode_root).expect("create Unicode input directory");
    let first_image = unicode_root.join("\u{6b63}\u{9762}.png");
    let second_image = unicode_root.join("\u{5074}\u{9762}.png");
    image::RgbImage::from_pixel(4, 3, image::Rgb([180, 90, 30]))
        .save(&first_image)
        .expect("write first image");
    image::RgbImage::from_pixel(3, 4, image::Rgb([30, 90, 180]))
        .save(&second_image)
        .expect("write second image");
    fs::write(request_root.join("condition.obj"), b"v 0 0 0\n").expect("write condition OBJ");

    let unicode_prompt = "\u{9752}\u{9285}\u{306e}\u{4eee}\u{9762} facade \u{e9}tendue";
    let cases = [
        ("single-image", "image", false, 1_usize),
        ("multi-image", "image", false, 2),
        ("unicode-text", "image", true, 0),
        ("bbox-condition", "bbox", false, 1),
        ("voxel-condition", "voxel", false, 1),
        ("point-cloud-condition", "pointCloud", false, 1),
    ];

    for (index, (name, condition_type, text_to, expected_images)) in cases.into_iter().enumerate() {
        fs::write(
            request_root.join("panel.ini"),
            format!(
                "generation_type=Manual\nversion=two\nmaterial=Shaded\nresolution=2K\n\
                 text_to={}\nbypass=1\ncondition_type={condition_type}\nmodel=obj\n",
                u8::from(text_to)
            ),
        )
        .expect("write panel staging");
        fs::write(request_root.join("prompt.bin"), unicode_prompt.as_bytes())
            .expect("write Unicode prompt");
        let images = if expected_images == 2 {
            format!(
                "{}\n{}\n",
                first_image.to_string_lossy(),
                second_image.to_string_lossy()
            )
        } else {
            format!("{}\n", first_image.to_string_lossy())
        };
        fs::write(request_root.join("images.txt"), images).expect("write image staging");

        let sid = format!("phase5-{index}-{name}");
        let prepared = prepare_host_task(&root.0, sid.clone()).expect("prepare host task");
        assert_eq!(prepared.task["type"], condition_type);
        assert_eq!(prepared.task["config"]["model"], "obj");
        assert_eq!(
            prepared.task["image"]
                .as_array()
                .expect("task image array")
                .len(),
            expected_images
        );
        if text_to {
            assert_eq!(prepared.task["prompt"], unicode_prompt);
            assert_eq!(prepared.task["config"]["text"], unicode_prompt);
        } else {
            assert_eq!(prepared.task["prompt"], "");
        }
        if condition_type == "image" {
            assert_eq!(prepared.task["condition"], json!({}));
        } else {
            assert_eq!(prepared.task["condition"]["format"], "obj");
        }

        let snapshot = write_task_snapshot(&root.0, &prepared).expect("write task snapshot");
        let submitted = send_control(
            &descriptor,
            &json!({"command":"submit_snapshot","sid":sid,"snapshot":snapshot}),
            Duration::from_secs(2),
        )
        .await
        .expect("submit staged task");
        assert_eq!(submitted["ok"], true);

        let mut browser = connect(&descriptor, ORIGIN).await;
        let leased = exchange(&mut browser, json!({"type":"fetch_task"})).await;
        assert_eq!(leased["sid"], sid);
        assert_eq!(leased["task"], prepared.task);
        assert_eq!(
            exchange(
                &mut browser,
                model_request(Some(&sid), &format!("{name}.obj"))
            )
            .await["data"],
            "OK"
        );
        browser.close(None).await.expect("close browser");

        let begin = send_control(
            &descriptor,
            &json!({"command":"begin_import"}),
            Duration::from_secs(2),
        )
        .await
        .expect("begin generated import");
        assert_eq!(begin["ok"], true);
        assert_eq!(begin["source"], "generated");
        assert_eq!(begin["owner"], sid);
        assert_eq!(
            send_control(
                &descriptor,
                &json!({"command":"ack_import"}),
                Duration::from_secs(2),
            )
            .await
            .expect("ack generated import")["ok"],
            true
        );
    }

    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_five_pbr_sid_and_direct_fifo_survive_restart_without_overwrite() {
    let root = TestRoot::new("phase-five-persistence");
    let (descriptor, daemon) = start(&root.0).await;
    let sid = "phase5-pbr-task";
    let submitted = send_control(
        &descriptor,
        &json!({"command":"submit_task","sid":sid,"task":task(sid,"Manual")}),
        Duration::from_secs(2),
    )
    .await
    .expect("submit PBR task");
    assert_eq!(submitted["ok"], true);

    let pbr_files = json!({
        "pbr":[
            {"filename":"pbr.obj","format":"obj","length":0,
             "content":"data:model/obj;base64,diAwIDAgMAo="},
            {"filename":"pbr.mtl","format":"mtl","length":0,
             "content":"data:model/mtl;base64,bmV3bXRsIG0K"},
            {"filename":"basecolor.png","format":"png","length":0,
             "content":"data:image/png;base64,QUxCRURP"},
            {"filename":"normal.png","format":"png","length":0,
             "content":"data:image/png;base64,Tk9STUFM"},
            {"filename":"roughness.png","format":"png","length":0,
             "content":"data:image/png;base64,Uk9VR0g="},
            {"filename":"metallic.png","format":"png","length":0,
             "content":"data:image/png;base64,TUVUQUw="}
        ],
        "shaded":[]
    });
    let pbr_request = json!({
        "type":"send_model",
        "data":{"sid":sid,"files":pbr_files,"location":[0,0,0]}
    });
    let direct = |name: &str, content: &str| {
        json!({
            "type":"send_model",
            "data":{"files":[{
                "filename":name,"format":"obj","length":0,
                "content":format!("data:model/obj;base64,{content}")
            }],"location":[0,0,0]}
        })
    };

    let mut browser = connect(&descriptor, ORIGIN).await;
    let material = exchange(&mut browser, json!({"type":"fetch_material_config"})).await;
    assert_eq!(material["config"]["model"], "obj");
    assert!(material.to_string().find("usdz").is_none());
    assert_eq!(
        exchange(&mut browser, json!({"type":"fetch_task"})).await["sid"],
        sid
    );
    assert_eq!(
        exchange(&mut browser, pbr_request.clone()).await["data"],
        "OK"
    );
    assert_eq!(
        exchange(&mut browser, direct("direct-a.obj", "QQo=")).await["data"],
        "OK"
    );
    assert_eq!(
        exchange(&mut browser, direct("direct-b.obj", "Qgo=")).await["data"],
        "OK"
    );
    browser.close(None).await.expect("close first browser");
    stop(&descriptor, daemon).await;

    let (descriptor, daemon) = start(&root.0).await;
    let mut reconnected = connect(&descriptor, ORIGIN).await;
    assert_eq!(
        exchange(&mut reconnected, pbr_request.clone()).await,
        json!({"type":"send_model_return","sid":sid,"data":"OK"})
    );
    let mut changed = pbr_request.clone();
    changed["data"]["files"]["pbr"][5]["content"] =
        Value::String("data:image/png;base64,Q0hBTkdFRA==".to_owned());
    assert_eq!(exchange(&mut reconnected, changed).await["data"], "Fail");
    let mut unknown = pbr_request.clone();
    unknown["data"]["sid"] = Value::String("phase5-unknown".to_owned());
    assert_eq!(exchange(&mut reconnected, unknown).await["data"], "Fail");
    assert_eq!(
        exchange(&mut reconnected, direct("direct-c.obj", "Qwo=")).await["data"],
        "OK"
    );
    reconnected
        .close(None)
        .await
        .expect("close reconnected browser");

    for expected in [b"A\n".as_slice(), b"B\n".as_slice(), b"C\n".as_slice()] {
        let begin = send_control(
            &descriptor,
            &json!({"command":"begin_import"}),
            Duration::from_secs(2),
        )
        .await
        .expect("begin inbox import");
        assert_eq!(begin["source"], "inbox");
        assert_eq!(
            fs::read(root.0.join("assets/import-current/RodinResult.obj"))
                .expect("read stable inbox model"),
            expected
        );
        assert_eq!(
            send_control(
                &descriptor,
                &json!({"command":"ack_import"}),
                Duration::from_secs(2),
            )
            .await
            .expect("ack inbox import")["ok"],
            true
        );
    }

    let generated = send_control(
        &descriptor,
        &json!({"command":"begin_import"}),
        Duration::from_secs(2),
    )
    .await
    .expect("begin generated PBR import");
    assert_eq!(generated["source"], "generated");
    assert_eq!(generated["owner"], sid);
    let import_root = root.0.join("assets/import-current");
    for filename in [
        "RodinResult.obj",
        "RodinResult.mtl",
        "basecolor.png",
        "normal.png",
        "roughness.png",
        "metallic.png",
    ] {
        assert!(import_root.join(filename).is_file(), "missing {filename}");
    }
    assert_eq!(
        send_control(
            &descriptor,
            &json!({"command":"ack_import"}),
            Duration::from_secs(2),
        )
        .await
        .expect("ack generated PBR import")["ok"],
        true
    );
    let mut stale_socket = connect(&descriptor, ORIGIN).await;
    let mut stale_sid_direct = direct("direct-after-import.obj", "Q0hBTkdFRAo=");
    stale_sid_direct["data"]["sid"] = Value::String(sid.to_owned());
    assert_eq!(
        exchange(&mut stale_socket, stale_sid_direct).await["data"],
        "OK"
    );
    stale_socket
        .close(None)
        .await
        .expect("close stale sid browser");
    let stale_begin = send_control(
        &descriptor,
        &json!({"command":"begin_import"}),
        Duration::from_secs(2),
    )
    .await
    .expect("begin stale sid inbox import");
    assert_eq!(stale_begin["source"], "inbox");
    assert_eq!(
        send_control(
            &descriptor,
            &json!({"command":"ack_import"}),
            Duration::from_secs(2),
        )
        .await
        .expect("ack stale sid inbox import")["ok"],
        true
    );
    let status = send_control(
        &descriptor,
        &json!({"command":"status"}),
        Duration::from_secs(2),
    )
    .await
    .expect("final status");
    assert_eq!(status["importable"], false);
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frozen_json_fixtures_match_exactly_over_real_websockets() {
    let direct: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/flows/01-connection-and-direct-publish.json"
    )))
    .expect("direct fixture");
    let simready: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/flows/04-simready-default.json"
    )))
    .expect("SimReady fixture");
    let failures: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/cases/send-model-failures.json"
    )))
    .expect("failure fixture");
    let nested: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/cases/nested-result-files.json"
    )))
    .expect("nested fixture");

    let root = TestRoot::new("fixture-direct");
    let (descriptor, daemon) = start(&root.0).await;
    let mut socket = connect(&descriptor, ORIGIN).await;
    let messages = direct["messages"].as_array().expect("direct messages");
    let (pairs, remainder) = messages.as_slice().as_chunks::<2>();
    assert!(remainder.is_empty());
    for pair in pairs {
        assert_eq!(
            exchange(&mut socket, pair[0]["message"].clone()).await,
            pair[1]["message"]
        );
    }
    let simready_messages = simready["messages"].as_array().expect("SimReady messages");
    let (pairs, remainder) = simready_messages.as_slice().as_chunks::<2>();
    assert!(remainder.is_empty());
    for pair in pairs {
        assert_eq!(
            exchange(&mut socket, pair[0]["message"].clone()).await,
            pair[1]["message"]
        );
    }
    for case in failures["cases"].as_array().expect("failure cases") {
        assert_eq!(
            exchange(&mut socket, case["request"].clone()).await,
            case["response"]
        );
    }
    for case in nested["cases"].as_array().expect("nested cases") {
        assert_eq!(
            exchange(&mut socket, case["request"].clone()).await,
            case["response"]
        );
    }
    stop(&descriptor, daemon).await;

    let task_flow: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/flows/02-task-roundtrip.json"
    )))
    .expect("task fixture");
    let messages = task_flow["messages"].as_array().expect("task messages");
    let root = TestRoot::new("fixture-task");
    let (descriptor, daemon) = start(&root.0).await;
    let submitted = send_control(
        &descriptor,
        &json!({
            "command":"submit_task",
            "sid":"phase0-task-001",
            "task":messages[1]["message"]["task"].clone()
        }),
        Duration::from_secs(1),
    )
    .await
    .expect("submit fixture task");
    assert_eq!(submitted["ok"], true);
    let mut socket = connect(&descriptor, ORIGIN).await;
    let (pairs, remainder) = messages.as_slice().as_chunks::<2>();
    assert!(remainder.is_empty());
    for pair in pairs {
        assert_eq!(
            exchange(&mut socket, pair[0]["message"].clone()).await,
            pair[1]["message"]
        );
    }
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_four_staging_observer_syncs_config_and_preview_without_cli() {
    let root = TestRoot::new("phase-four-staging-observer");
    let (descriptor, daemon) = start(&root.0).await;
    let request_root = root.0.join("host").join("request");
    fs::write(
        request_root.join("panel.ini"),
        "generation_type=Manual\nversion=two\nmaterial=PBR\nresolution=1K\n\
         height=321\nalign=Center\npolygons=Quad\nquality=1000000\ntext_to=0\n\
         bypass=0\nmode=Default\nbrilliant_mode=gen-2.5-high\ncondition_type=image\n\
         voxel_condition_cfg=Rough\nvoxel_condition_weight=0.5\n\
         pcd_condition_uncertainty=0.01\nmodel=obj\n",
    )
    .expect("write panel staging");
    let input = root.0.join("observer-input.png");
    image::RgbImage::from_pixel(4, 3, image::Rgb([32, 96, 160]))
        .save(&input)
        .expect("write preview input");
    fs::write(
        request_root.join("images.txt"),
        input.to_string_lossy().as_bytes(),
    )
    .expect("write image list");
    fs::write(
        request_root.join("preview.txt"),
        input.to_string_lossy().as_bytes(),
    )
    .expect("write preview marker");

    let mut socket = connect(&descriptor, ORIGIN).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let material = exchange(&mut socket, json!({"type":"fetch_material_config"})).await;
        if material["config"]["type"] == "Manual" && material["config"]["height"] == 321 {
            assert_eq!(material["config"]["material"]["type"], json!(["PBR"]));
            assert_eq!(material["config"]["align"], "Center");
            assert_eq!(material["config"]["quality"], 1_000_000);
            assert_eq!(material["config"]["mode"], "Brilliant");
            assert!(material["config"].get("brilliant_mode").is_none());
            assert_eq!(material["config"]["model"], "obj");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "panel staging was not observed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let preview = root.0.join("host").join("status").join("preview.png");
    let preview_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if fs::read(&preview).is_ok_and(|bytes| bytes.starts_with(b"\x89PNG")) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < preview_deadline,
            "preview staging was not observed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    socket.close(None).await.expect("close observer browser");
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_four_sync_submit_and_retry_use_the_persisted_snapshot() {
    let root = TestRoot::new("phase-four-host");
    let (descriptor, daemon) = start(&root.0).await;
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/flows/02-task-roundtrip.json"
    )))
    .expect("task fixture");
    let original = fixture["messages"][1]["message"]["task"].clone();
    let config = original["config"].clone();

    let synced = send_control(
        &descriptor,
        &json!({
            "command":"sync_config",
            "config":config,
            "condition_type":"image"
        }),
        Duration::from_secs(1),
    )
    .await
    .expect("sync panel config");
    assert_eq!(synced["ok"], true);

    let mut socket = connect(&descriptor, ORIGIN).await;
    let material = exchange(&mut socket, json!({"type":"fetch_material_config"})).await;
    assert_eq!(material["config"], original["config"]);
    assert_eq!(material["config"]["model"], "obj");
    assert!(material["config"].get("simReadyOn").is_none());
    socket.close(None).await.expect("close material browser");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let traversal = send_control(
        &descriptor,
        &json!({
            "command":"submit_snapshot",
            "sid":"../outside",
            "snapshot":"host-task-../outside.json"
        }),
        Duration::from_secs(1),
    )
    .await
    .expect("reject traversal snapshot");
    assert_eq!(traversal["ok"], false);

    fs::create_dir_all(root.0.join("staging")).expect("create staging");
    let snapshot = "host-task-phase4-task-001.json";
    fs::write(
        root.0.join("staging").join(snapshot),
        serde_json::to_vec(&original).expect("serialize task"),
    )
    .expect("write task snapshot");
    let submitted = send_control(
        &descriptor,
        &json!({
            "command":"submit_snapshot",
            "sid":"phase4-task-001",
            "snapshot":snapshot
        }),
        Duration::from_secs(1),
    )
    .await
    .expect("submit snapshot");
    assert_eq!(
        submitted["ok"], false,
        "fixture SID must match the snapshot SID"
    );

    let mut first = original.clone();
    first["id"] = Value::String("phase4-task-001".to_owned());
    fs::write(
        root.0.join("staging").join(snapshot),
        serde_json::to_vec(&first).expect("serialize matching task"),
    )
    .expect("rewrite matching snapshot");
    let submitted = send_control(
        &descriptor,
        &json!({
            "command":"submit_snapshot",
            "sid":"phase4-task-001",
            "snapshot":snapshot
        }),
        Duration::from_secs(1),
    )
    .await
    .expect("submit matching snapshot");
    assert_eq!(submitted["ok"], true);
    let mut socket = connect(&descriptor, ORIGIN).await;
    let leased = exchange(&mut socket, json!({"type":"fetch_task"})).await;
    assert_eq!(leased["task"], first);
    socket.close(None).await.expect("close first browser");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let cancelled = send_control(
        &descriptor,
        &json!({"command":"cancel"}),
        Duration::from_secs(1),
    )
    .await
    .expect("cancel first task");
    assert_eq!(cancelled["ok"], true);
    fs::create_dir_all(root.0.join("host/request")).expect("create host request");
    fs::write(
        root.0.join("host/request/images.txt"),
        "partially-overwritten-input.png",
    )
    .expect("mutate current host staging");

    let retried = send_control(
        &descriptor,
        &json!({"command":"retry_current","sid":"phase4-task-002"}),
        Duration::from_secs(1),
    )
    .await
    .expect("retry immutable snapshot");
    assert_eq!(retried["ok"], true);
    let mut second = connect(&descriptor, ORIGIN).await;
    let retry_task = exchange(&mut second, json!({"type":"fetch_task"})).await;
    let mut expected = first;
    expected["id"] = Value::String("phase4-task-002".to_owned());
    assert_eq!(retry_task["task"], expected);
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmed_submit_replaces_pending_and_processing_but_preserves_ready_result() {
    let root = TestRoot::new("replace-active-submit");
    let (descriptor, daemon) = start(&root.0).await;
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol-fixtures/v1/flows/02-task-roundtrip.json"
    )))
    .expect("task fixture");
    let template = fixture["messages"][1]["message"]["task"].clone();
    let submit = |sid: &str, replace_active: bool| {
        let snapshot = format!("host-task-{sid}.json");
        let mut submitted_task = template.clone();
        submitted_task["id"] = Value::String(sid.to_owned());
        fs::create_dir_all(root.0.join("staging")).expect("create staging");
        fs::write(
            root.0.join("staging").join(&snapshot),
            serde_json::to_vec(&submitted_task).expect("serialize task"),
        )
        .expect("write task snapshot");
        json!({
            "command":"submit_snapshot",
            "sid":sid,
            "snapshot":snapshot,
            "replace_active":replace_active
        })
    };

    assert_eq!(
        send_control(
            &descriptor,
            &submit("pending-task", false),
            Duration::from_secs(1),
        )
        .await
        .expect("submit pending task")["ok"],
        true
    );
    assert_eq!(
        send_control(
            &descriptor,
            &submit("rejected-task", false),
            Duration::from_secs(1),
        )
        .await
        .expect("reject unconfirmed replacement")["ok"],
        false
    );
    assert_eq!(
        send_control(
            &descriptor,
            &submit("processing-task", true),
            Duration::from_secs(1),
        )
        .await
        .expect("replace pending task")["ok"],
        true
    );

    let mut socket = connect(&descriptor, ORIGIN).await;
    assert_eq!(
        exchange(
            &mut socket,
            model_request(Some("pending-task"), "late-pending.obj")
        )
        .await["data"],
        "Fail"
    );
    assert_eq!(
        exchange(&mut socket, json!({"type":"fetch_task"})).await["sid"],
        "processing-task"
    );
    socket
        .close(None)
        .await
        .expect("close processing connection");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        send_control(
            &descriptor,
            &submit("ready-task", true),
            Duration::from_secs(1),
        )
        .await
        .expect("replace processing task")["ok"],
        true
    );
    let mut socket = connect(&descriptor, ORIGIN).await;
    assert_eq!(
        exchange(
            &mut socket,
            model_request(Some("processing-task"), "late-processing.obj")
        )
        .await["data"],
        "Fail"
    );
    assert_eq!(
        exchange(&mut socket, json!({"type":"fetch_task"})).await["sid"],
        "ready-task"
    );
    assert_eq!(
        exchange(
            &mut socket,
            model_request(Some("ready-task"), "RodinResult.obj")
        )
        .await["data"],
        "OK"
    );
    assert_eq!(
        send_control(
            &descriptor,
            &submit("blocked-by-result", true),
            Duration::from_secs(1),
        )
        .await
        .expect("preserve ready result")["ok"],
        false
    );
    assert_eq!(
        exchange(
            &mut socket,
            model_request(Some("ready-task"), "RodinResult.obj")
        )
        .await["data"],
        "OK"
    );
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_four_text_submission_reaches_the_browser_with_the_prompt() {
    let root = TestRoot::new("phase-four-text");
    let (descriptor, daemon) = start(&root.0).await;
    let request = root.0.join("host/request");
    fs::create_dir_all(&request).expect("create host request");
    fs::write(
        request.join("panel.ini"),
        "generation_type=Manual\nversion=two\nmaterial=Shaded\nresolution=2K\n\
         text_to=1\nbypass=1\ncondition_type=image\nmodel=obj\n",
    )
    .expect("write text panel");
    fs::write(request.join("prompt.bin"), "bronze mask").expect("write text prompt");

    let sid = "phase4-text-loopback";
    let prepared = prepare_host_task(&root.0, sid.to_owned()).expect("prepare text task");
    let snapshot = write_task_snapshot(&root.0, &prepared).expect("write text snapshot");
    let submitted = send_control(
        &descriptor,
        &json!({"command":"submit_snapshot","sid":sid,"snapshot":snapshot}),
        Duration::from_secs(1),
    )
    .await
    .expect("submit text task");
    assert_eq!(submitted["ok"], true);

    let mut socket = connect(&descriptor, ORIGIN).await;
    let leased = exchange(&mut socket, json!({"type":"fetch_task"})).await;
    assert_eq!(leased["sid"], sid);
    assert_eq!(leased["task"]["prompt"], "bronze mask");
    assert_eq!(leased["task"]["config"]["textTo"], true);
    assert_eq!(leased["task"]["config"]["text"], "bronze mask");
    assert_eq!(leased["task"]["image"], json!([]));
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_fetch_and_result_publish_preserve_single_ownership() {
    let root = TestRoot::new("concurrency");
    let mut config = test_config(&root.0);
    config.lease_duration = Duration::from_secs(10);
    let (descriptor, daemon) = start_with_config(config).await;
    send_control(
        &descriptor,
        &json!({
            "command":"submit_task",
            "sid":"concurrent-task",
            "task":task("concurrent-task","Manual")
        }),
        Duration::from_secs(1),
    )
    .await
    .expect("submit task");
    let mut first = connect(&descriptor, ORIGIN).await;
    let mut second = connect(&descriptor, ORIGIN).await;
    let (first_fetch, second_fetch) = tokio::join!(
        exchange(&mut first, json!({"type":"fetch_task"})),
        exchange(&mut second, json!({"type":"fetch_task"}))
    );
    let leased = [&first_fetch, &second_fetch]
        .into_iter()
        .filter(|response| response.get("sid").is_some())
        .count();
    assert_eq!(leased, 1);
    assert_eq!(
        [&first_fetch, &second_fetch]
            .into_iter()
            .filter(|response| response["task"].is_null())
            .count(),
        1
    );

    let first_result = json!({
        "type":"send_model",
        "data":{"sid":"concurrent-task","files":[{
            "filename":"first.obj","format":"obj","length":0,
            "content":"data:model/obj;base64,YQo="
        }]}
    });
    let second_result = json!({
        "type":"send_model",
        "data":{"sid":"concurrent-task","files":[{
            "filename":"second.obj","format":"obj","length":0,
            "content":"data:model/obj;base64,Ygo="
        }]}
    });
    let (first_publish, second_publish) = tokio::join!(
        exchange(&mut first, first_result),
        exchange(&mut second, second_result)
    );
    let outcomes = [
        first_publish["data"].as_str(),
        second_publish["data"].as_str(),
    ];
    assert_eq!(
        outcomes
            .iter()
            .filter(|value| **value == Some("OK"))
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|value| **value == Some("Fail"))
            .count(),
        1
    );
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_origin_size_and_path_boundaries_fail_closed() {
    let root = TestRoot::new("frame-safety");
    let mut config = test_config(&root.0);
    config.max_message_size = 512;
    let (descriptor, daemon) = start_with_config(config).await;

    let mut fragmented = connect(&descriptor, ORIGIN).await;
    fragmented
        .send(Message::Frame(Frame::message(
            &b"{\"type\":\"fetch_"[..],
            OpCode::Data(Data::Text),
            false,
        )))
        .await
        .expect("send first fragment");
    fragmented
        .send(Message::Ping(vec![1, 2, 3].into()))
        .await
        .expect("send interleaved ping");
    fragmented
        .send(Message::Frame(Frame::message(
            &b"task\"}"[..],
            OpCode::Data(Data::Continue),
            true,
        )))
        .await
        .expect("send final fragment");
    let mut saw_pong = false;
    loop {
        match fragmented
            .next()
            .await
            .expect("fragment response")
            .expect("frame")
        {
            Message::Pong(payload) => saw_pong = payload.as_ref() == [1, 2, 3],
            Message::Text(text) => {
                assert_eq!(
                    serde_json::from_str::<Value>(&text).expect("fragment JSON"),
                    json!({"type":"fetch_task_return","task":null})
                );
                break;
            }
            frame => panic!("unexpected fragmented response: {frame:?}"),
        }
    }
    assert!(saw_pong);

    let traversal = json!({
        "type":"send_model",
        "data":{"files":[{
            "filename":"../escape.obj","format":"obj","length":0,
            "content":"data:model/obj;base64,YQo="
        }]}
    });
    assert_eq!(exchange(&mut fragmented, traversal).await["data"], "Fail");
    assert!(!root.0.join("escape.obj").exists());

    let mut binary = connect(&descriptor, ORIGIN).await;
    binary
        .send(Message::Binary(vec![0, 1, 2].into()))
        .await
        .expect("send binary");
    expect_connection_rejected(&mut binary).await;

    let mut oversized = connect(&descriptor, ORIGIN).await;
    oversized
        .send(Message::Text("x".repeat(513).into()))
        .await
        .expect("send oversized message");
    expect_connection_rejected(&mut oversized).await;

    let mut unmasked = connect(&descriptor, ORIGIN).await;
    write_raw(&mut unmasked, &[0x81, 0x02, b'{', b'}']).await;
    expect_connection_rejected(&mut unmasked).await;

    let mut invalid_utf8 = connect(&descriptor, ORIGIN).await;
    write_raw(&mut invalid_utf8, &masked_frame(0x81, &[0xff, 0xff])).await;
    expect_connection_rejected(&mut invalid_utf8).await;
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_liveness_is_removed_and_private_control_requires_its_token() {
    let root = TestRoot::new("liveness-auth");
    let (descriptor, daemon) = start(&root.0).await;
    let _socket = connect(&descriptor, ORIGIN).await;
    let response = send_control(
        &descriptor,
        &json!({
            "command":"submit_task",
            "sid":"timeout-task",
            "task":task("timeout-task","Manual")
        }),
        Duration::from_secs(2),
    )
    .await
    .expect("submit with timed-out browser");
    assert_eq!(response["browser_live"], false);
    for _ in 0..100 {
        let health = send_control(
            &descriptor,
            &json!({"command":"health"}),
            Duration::from_secs(1),
        )
        .await
        .expect("health");
        if health["connections"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let health = send_control(
        &descriptor,
        &json!({"command":"health"}),
        Duration::from_secs(1),
    )
    .await
    .expect("final health");
    assert_eq!(health["connections"], 0);

    let mut wrong_token = descriptor.clone();
    wrong_token.token = "00000000000000000000000000000000".to_owned();
    assert!(send_control(
        &wrong_token,
        &json!({"command":"shutdown"}),
        Duration::from_secs(1)
    )
    .await
    .is_err());
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_refresh_does_not_erase_the_cli_error_projection() {
    let root = TestRoot::new("error-projection-owner");
    let (descriptor, daemon) = start(&root.0).await;
    let error_path = root.0.join("host/status/error.txt");
    fs::write(
        &error_path,
        "code=sidecar_unavailable\ndetail=text mode requires a prompt\n",
    )
    .expect("write simulated CLI error projection");

    send_control(
        &descriptor,
        &json!({"command":"health"}),
        Duration::from_secs(1),
    )
    .await
    .expect("refresh status projections");

    assert_eq!(
        fs::read_to_string(error_path).expect("CLI error projection remains readable"),
        "code=sidecar_unavailable\ndetail=text mode requires a prompt\n"
    );
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_import_failure_retains_asset_and_ack_consumes_it() {
    let root = TestRoot::new("host-import");
    let (descriptor, daemon) = start(&root.0).await;
    let mut socket = connect(&descriptor, ORIGIN).await;
    assert_eq!(
        exchange(&mut socket, model_request(None, "web-result.obj")).await["data"],
        "OK"
    );

    let begin = send_control(
        &descriptor,
        &json!({"command":"begin_import"}),
        Duration::from_secs(2),
    )
    .await
    .expect("begin import");
    assert_eq!(begin["ok"], true);
    assert_eq!(begin["source"], "inbox");
    assert!(root
        .0
        .join("assets/import-current/RodinResult.obj")
        .is_file());

    let failed = send_control(
        &descriptor,
        &json!({"command":"fail_import"}),
        Duration::from_secs(2),
    )
    .await
    .expect("fail import");
    assert_eq!(failed["ok"], true);
    let status = send_control(
        &descriptor,
        &json!({"command":"status"}),
        Duration::from_secs(2),
    )
    .await
    .expect("status after failed import");
    assert_eq!(status["importable"], true);
    assert!(root
        .0
        .join("assets/import-current/RodinResult.obj")
        .is_file());

    assert_eq!(
        send_control(
            &descriptor,
            &json!({"command":"begin_import"}),
            Duration::from_secs(2),
        )
        .await
        .expect("retry import")["ok"],
        true
    );
    assert_eq!(
        send_control(
            &descriptor,
            &json!({"command":"ack_import"}),
            Duration::from_secs(2),
        )
        .await
        .expect("ack import")["ok"],
        true
    );
    let status = send_control(
        &descriptor,
        &json!({"command":"status"}),
        Duration::from_secs(2),
    )
    .await
    .expect("status after ACK");
    assert_eq!(status["importable"], false);
    assert!(!root.0.join("assets/import-current").exists());

    assert_eq!(
        send_control(
            &descriptor,
            &json!({
                "command":"diagnose",
                "host_version":"2026.1",
                "host_os":"windows",
                "session":"sensitive-session-value"
            }),
            Duration::from_secs(2),
        )
        .await
        .expect("diagnose")["ok"],
        true
    );
    let diagnostics = fs::read_to_string(root.0.join("host/status/diagnostics.txt"))
        .expect("diagnostics projection");
    assert!(diagnostics.contains("host_version=2026.1"));
    assert!(diagnostics.contains("output_directory_writable=1"));
    assert!(diagnostics.contains("session_hash="));
    assert!(!diagnostics.contains("sensitive-session-value"));
    assert!(!diagnostics.contains(root.0.to_string_lossy().as_ref()));
    assert!(root.0.join("host/status/bridge.txt").is_file());
    assert!(root.0.join("host/status/task.txt").is_file());
    assert!(root.0.join("host/status/import.txt").is_file());
    assert!(!fs::read_dir(root.0.join("host/status"))
        .expect("status directory")
        .map(|entry| entry.expect("status entry").file_name())
        .any(|name| name.to_string_lossy().starts_with(".write-probe-")));
    drop(socket);
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_port_scans_conflicts_and_fixed_conflicts_fail() {
    let mut reserved = None;
    for port in 40_000..60_000_u16 {
        let Ok(first) = StdTcpListener::bind(("127.0.0.1", port)) else {
            continue;
        };
        if StdTcpListener::bind(("127.0.0.1", port + 1)).is_ok() {
            reserved = Some((first, port));
            break;
        }
    }
    let (occupied, port) = reserved.expect("find adjacent loopback ports");

    let fixed_root = TestRoot::new("fixed-conflict");
    let mut fixed = test_config(&fixed_root.0);
    fixed.public_ports = port..=port;
    assert!(run_daemon(fixed, generate_token().expect("token"))
        .await
        .is_err());
    assert!(read_descriptor(&fixed_root.0).is_err());

    let scan_root = TestRoot::new("scan-conflict");
    let mut scanning = test_config(&scan_root.0);
    scanning.public_ports = port..=port + 1;
    let (descriptor, daemon) = start_with_config(scanning).await;
    assert_eq!(descriptor.public_port, port + 1);
    drop(occupied);
    stop(&descriptor, daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_monitor_stops_daemon_after_the_grace_period() {
    let root = TestRoot::new("host-monitor");
    let mut config = test_config(&root.0);
    config.host_pid = Some(u32::MAX);
    config.host_exit_grace = Duration::from_millis(100);
    let (descriptor, daemon) = start_with_config(config).await;
    tokio::time::timeout(Duration::from_secs(2), daemon)
        .await
        .expect("host monitor timeout")
        .expect("join daemon");
    assert!(read_descriptor(&root.0).is_err());
    assert!(send_control(
        &descriptor,
        &json!({"command":"health"}),
        Duration::from_millis(100)
    )
    .await
    .is_err());
}
