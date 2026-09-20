#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bridge_service::{
    detect_zbrush_ancestor, generate_preview, generate_token, is_healthy, prepare_host_task,
    process_exists, read_descriptor, read_panel_snapshot, read_preview_input, run_daemon,
    send_control, write_task_snapshot, ServiceConfig, BUILD_ID,
};
use serde_json::{json, Value};

#[derive(Debug)]
struct Arguments {
    root: PathBuf,
    host_pid: Option<u32>,
    no_open_browser: bool,
    host_version: Option<String>,
    session: Option<String>,
    command: String,
    command_args: Vec<OsString>,
}

#[tokio::main]
async fn main() -> ExitCode {
    match parse_arguments() {
        Ok(arguments) => {
            let root = arguments.root.clone();
            let clear_error_on_success = command_clears_error(&arguments.command);
            match run(arguments).await {
                Ok(()) => {
                    if clear_error_on_success {
                        clear_error_projection(&root);
                    }
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    write_error_projection(&root, message);
                    eprintln!("rodin-bridge: {message}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(message) => {
            eprintln!("rodin-bridge: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run(arguments: Arguments) -> Result<(), &'static str> {
    match arguments.command.as_str() {
        "daemon" => daemon(arguments).await,
        "ensure" => ensure(&arguments.root, effective_host_pid(arguments.host_pid)).await,
        "health" => control_auto(&arguments, json!({"command":"health"})).await,
        "shutdown" => control_auto(&arguments, json!({"command":"shutdown"})).await,
        "maintain" => control_auto(&arguments, json!({"command":"maintain"})).await,
        "open" => control_auto(&arguments, json!({"command":"open_rodin"})).await,
        "status" => control_auto(&arguments, json!({"command":"status"})).await,
        "begin-import" => control_auto(&arguments, json!({"command":"begin_import"})).await,
        "ack-import" => control_auto(&arguments, json!({"command":"ack_import"})).await,
        "fail-import" => control_auto(&arguments, json!({"command":"fail_import"})).await,
        "diagnose" => {
            control_auto(
                &arguments,
                json!({
                    "command":"diagnose",
                    "host_version":arguments.host_version.clone(),
                    "host_os":std::env::consts::OS,
                    "session":arguments.session.clone(),
                }),
            )
            .await
        }
        "sync-config" => {
            let _lock = HostRequestLock::acquire(&arguments.root)?;
            let panel = read_panel_snapshot(&arguments.root)?;
            control_auto(
                &arguments,
                json!({
                    "command":"sync_config",
                    "config":panel.config_value(),
                    "condition_type":panel.condition_type_name(),
                }),
            )
            .await
        }
        "submit" | "submit-replace" => {
            ensure(&arguments.root, effective_host_pid(arguments.host_pid)).await?;
            let _lock = HostRequestLock::acquire(&arguments.root)?;
            let sid = generate_token().map_err(|_| "cannot generate task SID")?;
            let prepared = prepare_host_task(&arguments.root, sid.clone())?;
            let snapshot = write_task_snapshot(&arguments.root, &prepared)?;
            let replace_active = arguments.command == "submit-replace";
            control_auto(
                &arguments,
                json!({
                    "command":"submit_snapshot",
                    "sid":sid,
                    "snapshot":snapshot,
                    "replace_active":replace_active
                }),
            )
            .await
        }
        "retry" => {
            let sid = generate_token().map_err(|_| "cannot generate task SID")?;
            control_auto(&arguments, json!({"command":"retry_current","sid":sid})).await
        }
        "cancel" => control_auto(&arguments, json!({"command":"cancel"})).await,
        "clear" => control_auto(&arguments, json!({"command":"clear"})).await,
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
            control_auto(
                &arguments,
                json!({"command":"submit_task","sid":sid,"task":task}),
            )
            .await
        }
        "preview" => {
            let (input, output) = if arguments.command_args.is_empty() {
                let input = read_preview_input(&arguments.root)?;
                (input, arguments.root.join("host/status/preview.png"))
            } else {
                (
                    PathBuf::from(required_arg(&arguments.command_args, 0)?),
                    PathBuf::from(required_arg(&arguments.command_args, 1)?),
                )
            };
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
    cleanup_idle_sibling_daemons(root).await;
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
    let _ = fs::remove_file(token_path);
    Err("daemon did not become healthy")
}

async fn cleanup_idle_sibling_daemons(root: &Path) {
    let Some(sessions_root) = root.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(sessions_root) else {
        return;
    };

    for entry in entries.flatten() {
        let sibling = entry.path();
        if sibling == root || !sibling.is_dir() || !sibling_task_is_idle(&sibling) {
            continue;
        }
        let Ok(descriptor) = read_descriptor(&sibling) else {
            continue;
        };
        if !process_exists(descriptor.pid) {
            continue;
        }
        let Ok(health) = send_control(
            &descriptor,
            &json!({"command":"health"}),
            Duration::from_secs(1),
        )
        .await
        else {
            continue;
        };
        if health.get("ok").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        if send_control(
            &descriptor,
            &json!({"command":"shutdown"}),
            Duration::from_secs(1),
        )
        .await
        .is_ok()
        {
            let _ = wait_for_shutdown(descriptor.pid).await;
        }
    }
}

fn sibling_task_is_idle(root: &Path) -> bool {
    fs::read_to_string(root.join("host").join("status").join("task.txt"))
        .is_ok_and(|body| body.lines().any(|line| line.trim() == "status=idle"))
}

async fn control_auto(arguments: &Arguments, command: Value) -> Result<(), &'static str> {
    let first = control_once(&arguments.root, &command).await;
    let response = match first {
        Ok(response) => response,
        Err(()) => {
            ensure(&arguments.root, effective_host_pid(arguments.host_pid)).await?;
            control_once(&arguments.root, &command)
                .await
                .map_err(|()| "control request failed after daemon restart")?
        }
    };
    println!("{response}");
    if response.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err("control request was rejected")
    }
}

async fn control_once(root: &Path, command: &Value) -> Result<Value, ()> {
    let descriptor = read_descriptor(root).map_err(|_| ())?;
    let response = send_control(&descriptor, command, Duration::from_secs(5))
        .await
        .map_err(|_| ())?;
    Ok(response)
}

fn effective_host_pid(explicit: Option<u32>) -> Option<u32> {
    explicit.or_else(|| detect_zbrush_ancestor(std::process::id()))
}

fn write_error_projection(root: &Path, message: &'static str) {
    let (code, action) = error_projection_details(message);
    let body = format!("code={code}\ndetail={message}\naction={action}\n");
    let _ = write_status_file(root, "error.txt", &body);
}

fn command_clears_error(command: &str) -> bool {
    !matches!(
        command,
        "daemon" | "status" | "health" | "diagnose" | "maintain"
    )
}

fn error_projection_details(message: &'static str) -> (&'static str, &'static str) {
    match message {
        "cannot start daemon" | "daemon did not become healthy" => (
            "sidecar_start_failed",
            "Verify the sidecar exists, is trusted by the OS, and Rodin ports are available.",
        ),
        "existing daemon did not stop" => (
            "sidecar_restart_failed",
            "Close other Rodin Bridge processes, then retry Status.",
        ),
        "control request was rejected" => (
            "command_rejected",
            "Check Status; the requested asset or operation may not be available.",
        ),
        "text mode requires a prompt" | "image mode requires at least one image" => (
            "invalid_host_input",
            "Select the intended input mode, stage its input again, then retry Generate.",
        ),
        message if message.starts_with("panel configuration") => (
            "invalid_host_input",
            "Update a panel control to restage the configuration, then retry Generate.",
        ),
        _ => (
            "sidecar_unavailable",
            "Check the plugin installation and retry Status or Diagnostics.",
        ),
    }
}

fn clear_error_projection(root: &Path) {
    let path = root.join("host").join("status").join("error.txt");
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

fn write_status_file(root: &Path, name: &str, body: &str) -> std::io::Result<()> {
    let status_root = root.join("host").join("status");
    fs::create_dir_all(&status_root)?;
    let target = status_root.join(name);
    let revision = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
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
    let mut host_version = None;
    let mut session = None;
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
            Some("--host-version") => {
                host_version = Some(
                    values
                        .next()
                        .and_then(|value| value.to_str().map(str::to_owned))
                        .filter(|value| !value.is_empty() && value.len() <= 64)
                        .ok_or("--host-version needs a short UTF-8 value")?,
                );
            }
            Some("--session") => {
                session = Some(
                    values
                        .next()
                        .and_then(|value| value.to_str().map(str::to_owned))
                        .filter(|value| valid_session_component(value))
                        .ok_or("--session needs a safe path component")?,
                );
            }
            Some("--no-open-browser") => no_open_browser = true,
            Some(value) if !value.starts_with('-') => command = Some(value.to_owned()),
            _ => return Err("invalid option"),
        }
    }
    let root = match root {
        Some(root) => root,
        None => {
            host_version
                .as_deref()
                .filter(|value| is_modern_host_version(value))
                .ok_or("--root is required before ZBrush 2026.1")?;
            let session = session
                .as_deref()
                .filter(|value| valid_session_component(value))
                .ok_or("--session needs a safe path component")?;
            let executable = std::env::current_exe().map_err(|_| "cannot resolve executable")?;
            derive_modern_session_root(&executable, session)?
        }
    };
    if !root.is_absolute() {
        return Err("--root must be absolute");
    }
    let session = session.or_else(|| {
        root.file_name()
            .and_then(|value| value.to_str())
            .filter(|value| valid_session_component(value))
            .map(str::to_owned)
    });
    Ok(Arguments {
        root,
        host_pid,
        no_open_browser,
        host_version,
        session,
        command: command.ok_or("command is required")?,
        command_args,
    })
}

fn is_modern_host_version(value: &str) -> bool {
    let mut components = value.split('.');
    let Some(major) = components
        .next()
        .and_then(|value| value.parse::<u32>().ok())
    else {
        return false;
    };
    let minor = components
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    major > 2026 || major == 2026 && minor >= 1
}

fn valid_session_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !matches!(value, "." | "..")
        && !value.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '"' | '<' | '>' | '|' | '?' | '*'
                )
        })
        && !value.ends_with(' ')
        && !value.ends_with('.')
}

fn derive_modern_session_root(executable: &Path, session: &str) -> Result<PathBuf, &'static str> {
    if !valid_session_component(session) {
        return Err("--session needs a safe path component");
    }
    let bin = installation_bin(executable)?;
    let data = named_parent(bin, "RodinBridgeData")?;
    let zplugs = named_parent(data, "ZPlugs64")?;
    let zstartup = named_parent(zplugs, "ZStartup")?;
    let asset_root = zstartup
        .parent()
        .ok_or("sidecar is outside the standard ZBrush 2026.1 layout")?;
    Ok(asset_root
        .join("PluginData")
        .join("RodinBridge")
        .join("sessions")
        .join(session))
}

#[cfg(target_os = "macos")]
fn installation_bin(executable: &Path) -> Result<&Path, &'static str> {
    let macos = named_parent(executable, "MacOS")?;
    let contents = named_parent(macos, "Contents")?;
    let app = named_parent(contents, "RodinBridgeSidecar.app")?;
    named_parent(app, "bin")
}

#[cfg(not(target_os = "macos"))]
fn installation_bin(executable: &Path) -> Result<&Path, &'static str> {
    named_parent(executable, "bin")
}

fn named_parent<'a>(path: &'a Path, expected: &str) -> Result<&'a Path, &'static str> {
    let parent = path
        .parent()
        .ok_or("sidecar is outside the standard ZBrush 2026.1 layout")?;
    if parent
        .file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
    {
        Ok(parent)
    } else {
        Err("sidecar is outside the standard ZBrush 2026.1 layout")
    }
}

fn required_arg(arguments: &[OsString], index: usize) -> Result<&OsString, &'static str> {
    arguments.get(index).ok_or("command argument is missing")
}

struct HostRequestLock(PathBuf);

impl HostRequestLock {
    fn acquire(root: &Path) -> Result<Self, &'static str> {
        fs::create_dir_all(root.join("host").join("request"))
            .map_err(|_| "cannot create host request directory")?;
        let path = root.join("host").join("request.lock");
        if path.exists() {
            let owner_alive = fs::read_to_string(&path)
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok())
                .is_some_and(process_exists);
            if !owner_alive {
                let _ = fs::remove_file(&path);
            }
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| "another host snapshot is already in progress")?;
        if writeln!(file, "{}", std::process::id()).is_err() {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err("cannot persist host snapshot lock");
        }
        Ok(Self(path))
    }
}

impl Drop for HostRequestLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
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

#[cfg(test)]
mod tests {
    use super::{
        command_clears_error, derive_modern_session_root, error_projection_details,
        is_modern_host_version, valid_session_component,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn modern_version_and_session_validation_fail_closed() {
        assert!(is_modern_host_version("2026.1"));
        assert!(is_modern_host_version("2026.1.2"));
        assert!(is_modern_host_version("2027.0"));
        assert!(!is_modern_host_version("2026.0.1"));
        assert!(!is_modern_host_version("unknown"));
        assert!(valid_session_component("session-01"));
        for invalid in [
            "",
            ".",
            "..",
            "../escape",
            "folder/name",
            "C:escape",
            "quote\"escape",
            "trailing ",
            "trailing.",
        ] {
            assert!(
                !valid_session_component(invalid),
                "invalid session: {invalid}"
            );
        }
    }

    #[test]
    fn modern_root_is_derived_only_from_the_standard_install_layout() {
        #[cfg(target_os = "macos")]
        let executable = Path::new(
            "/asset/ZStartup/ZPlugs64/RodinBridgeData/bin/RodinBridgeSidecar.app/Contents/MacOS/rodin-bridge",
        );
        #[cfg(not(target_os = "macos"))]
        let executable = Path::new("/asset/ZStartup/ZPlugs64/RodinBridgeData/bin/rodin-bridge");
        assert_eq!(
            derive_modern_session_root(executable, "session-01").unwrap(),
            PathBuf::from("/asset/PluginData/RodinBridge/sessions/session-01")
        );
        #[cfg(target_os = "macos")]
        let invalid_executable = Path::new(
            "/asset/ZStartup/ZPlugs64/OtherData/bin/RodinBridgeSidecar.app/Contents/MacOS/rodin-bridge",
        );
        #[cfg(not(target_os = "macos"))]
        let invalid_executable = Path::new("/asset/ZStartup/ZPlugs64/OtherData/bin/rodin-bridge");
        assert!(derive_modern_session_root(invalid_executable, "session-01").is_err());

        #[cfg(target_os = "macos")]
        assert!(derive_modern_session_root(
            Path::new("/asset/ZStartup/ZPlugs64/RodinBridgeData/bin/rodin-bridge"),
            "session-01"
        )
        .is_err());
    }

    #[test]
    fn status_preserves_actionable_host_input_errors() {
        assert!(!command_clears_error("status"));
        assert!(!command_clears_error("health"));
        assert!(!command_clears_error("diagnose"));
        assert!(command_clears_error("submit"));
        assert!(command_clears_error("clear"));
        assert_eq!(
            error_projection_details("image mode requires at least one image").0,
            "invalid_host_input"
        );
        assert_eq!(
            error_projection_details("panel configuration is unavailable").0,
            "invalid_host_input"
        );
    }
}
