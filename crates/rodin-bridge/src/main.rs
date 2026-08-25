#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use bridge_service::{
    generate_preview, generate_token, is_healthy, process_exists, read_descriptor, run_daemon,
    send_control, ServiceConfig, BUILD_ID,
};
use serde_json::{json, Value};

#[derive(Debug)]
struct Arguments {
    root: PathBuf,
    host_pid: Option<u32>,
    no_open_browser: bool,
    command: String,
    command_args: Vec<OsString>,
}

#[tokio::main]
async fn main() -> ExitCode {
    match parse_arguments() {
        Ok(arguments) => match run(arguments).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("rodin-bridge: {message}");
                ExitCode::FAILURE
            }
        },
        Err(message) => {
            eprintln!("rodin-bridge: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run(arguments: Arguments) -> Result<(), &'static str> {
    match arguments.command.as_str() {
        "daemon" => daemon(arguments).await,
        "ensure" => ensure(&arguments.root, arguments.host_pid).await,
        "health" => control(&arguments.root, json!({"command":"health"})).await,
        "shutdown" => control(&arguments.root, json!({"command":"shutdown"})).await,
        "maintain" => control(&arguments.root, json!({"command":"maintain"})).await,
        "cancel" => {
            let sid = required_utf8_arg(&arguments.command_args, 0)?;
            control(&arguments.root, json!({"command":"cancel","sid":sid})).await
        }
        "clear" => {
            let sid = required_utf8_arg(&arguments.command_args, 0)?;
            control(&arguments.root, json!({"command":"clear","sid":sid})).await
        }
        "submit-json" => {
            let path = PathBuf::from(required_arg(&arguments.command_args, 0)?);
            let bytes = fs::read(path).map_err(|_| "cannot read task snapshot")?;
            if bytes.len() > 1024 * 1024 {
                return Err("task snapshot exceeds the control limit");
            }
            let task: Value =
                serde_json::from_slice(&bytes).map_err(|_| "task snapshot is invalid")?;
            let sid = task
                .get("id")
                .and_then(Value::as_str)
                .ok_or("task snapshot has no SID")?;
            control(
                &arguments.root,
                json!({"command":"submit_task","sid":sid,"task":task}),
            )
            .await
        }
        "preview" => {
            let input = PathBuf::from(required_arg(&arguments.command_args, 0)?);
            let output = PathBuf::from(required_arg(&arguments.command_args, 1)?);
            generate_preview(&input, &output).map_err(|_| "preview generation failed")
        }
        _ => Err("unknown command"),
    }
}

async fn daemon(arguments: Arguments) -> Result<(), &'static str> {
    let token_path = PathBuf::from(required_arg(&arguments.command_args, 0)?);
    let token = fs::read_to_string(&token_path).map_err(|_| "cannot read startup secret")?;
    fs::remove_file(&token_path).map_err(|_| "cannot consume startup secret")?;
    let mut config = ServiceConfig::production(arguments.root);
    config.host_pid = arguments.host_pid;
    if arguments.no_open_browser {
        config.rodin_url = None;
    }
    run_daemon(config, token.trim().to_owned())
        .await
        .map_err(|_| "daemon failed")
}

async fn ensure(root: &Path, host_pid: Option<u32>) -> Result<(), &'static str> {
    fs::create_dir_all(root).map_err(|_| "cannot create session directory")?;
    let _lock = EnsureLock::acquire(root).await?;
    if let Ok(descriptor) = read_descriptor(root) {
        let health = send_control(
            &descriptor,
            &json!({"command":"health"}),
            Duration::from_secs(1),
        )
        .await;
        if health.as_ref().is_ok_and(|value| {
            descriptor.build_id == BUILD_ID
                && value.get("ok").and_then(Value::as_bool) == Some(true)
                && value.get("build_id").and_then(Value::as_str) == Some(BUILD_ID)
        }) {
            println!("ok=1 public_port={}", descriptor.public_port);
            return Ok(());
        }
        if health.is_ok() {
            let _ = send_control(
                &descriptor,
                &json!({"command":"shutdown"}),
                Duration::from_secs(1),
            )
            .await;
            if !wait_for_shutdown(descriptor.pid).await {
                return Err("existing daemon did not stop");
            }
        }
    }

    let token = generate_token().map_err(|_| "cannot generate startup secret")?;
    let token_path = root.join(format!("bridge.start.{}.token", std::process::id()));
    write_startup_secret(&token_path, &token)?;
    if spawn_daemon(root, host_pid, &token_path).is_err() {
        let _ = fs::remove_file(&token_path);
        return Err("cannot start daemon");
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(descriptor) = read_descriptor(root) {
            if descriptor.build_id == BUILD_ID && is_healthy(&descriptor).await {
                println!("ok=1 public_port={}", descriptor.public_port);
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("daemon did not become healthy")
}

async fn control(root: &Path, command: Value) -> Result<(), &'static str> {
    let descriptor = read_descriptor(root).map_err(|_| "daemon descriptor is unavailable")?;
    let response = send_control(&descriptor, &command, Duration::from_secs(5))
        .await
        .map_err(|_| "control request failed")?;
    println!("{response}");
    if response.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err("control request was rejected")
    }
}

fn write_startup_secret(path: &Path, token: &str) -> Result<(), &'static str> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "cannot create startup secret")?;
    file.write_all(token.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|_| "cannot persist startup secret")
}

fn spawn_daemon(root: &Path, host_pid: Option<u32>, token_path: &Path) -> std::io::Result<()> {
    let executable = std::env::current_exe()?;
    let mut command = Command::new(executable);
    command.arg("--root").arg(root);
    if let Some(host_pid) = host_pid {
        command.arg("--host-pid").arg(host_pid.to_string());
    }
    command
        .arg("daemon")
        .arg(token_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }
    command.spawn().map(|_| ())
}

async fn wait_for_shutdown(old_pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !process_exists(old_pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn parse_arguments() -> Result<Arguments, &'static str> {
    let mut values = std::env::args_os().skip(1).peekable();
    let mut root = None;
    let mut host_pid = None;
    let mut no_open_browser = false;
    let mut command = None;
    let mut command_args = Vec::new();
    while let Some(value) = values.next() {
        if command.is_some() {
            command_args.push(value);
            command_args.extend(values);
            break;
        }
        match value.to_str() {
            Some("--root") => {
                root = Some(PathBuf::from(values.next().ok_or("--root needs a path")?))
            }
            Some("--host-pid") => {
                host_pid = Some(
                    values
                        .next()
                        .and_then(|value| value.to_str().and_then(|value| value.parse().ok()))
                        .ok_or("--host-pid needs an integer")?,
                )
            }
            Some("--host-version" | "--session") => {
                values.next().ok_or("option needs a value")?;
            }
            Some("--no-open-browser") => no_open_browser = true,
            Some(value) if !value.starts_with('-') => command = Some(value.to_owned()),
            _ => return Err("invalid option"),
        }
    }
    let root = root.ok_or("--root is required")?;
    if !root.is_absolute() {
        return Err("--root must be absolute");
    }
    Ok(Arguments {
        root,
        host_pid,
        no_open_browser,
        command: command.ok_or("command is required")?,
        command_args,
    })
}

fn required_arg(arguments: &[OsString], index: usize) -> Result<&OsString, &'static str> {
    arguments.get(index).ok_or("command argument is missing")
}

fn required_utf8_arg(arguments: &[OsString], index: usize) -> Result<&str, &'static str> {
    required_arg(arguments, index)?
        .to_str()
        .ok_or("command argument is not valid UTF-8")
}

struct EnsureLock(PathBuf);

impl EnsureLock {
    async fn acquire(root: &Path) -> Result<Self, &'static str> {
        let path = root.join("ensure.lock");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    writeln!(file, "{}", std::process::id())
                        .map_err(|_| "cannot write ensure lock")?;
                    return Ok(Self(path));
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if fs::read_to_string(&path)
                        .ok()
                        .and_then(|value| value.trim().parse::<u32>().ok())
                        .is_some_and(|pid| !process_exists(pid))
                    {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err("another ensure operation did not finish");
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(_) => return Err("cannot create ensure lock"),
            }
        }
    }
}

impl Drop for EnsureLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
