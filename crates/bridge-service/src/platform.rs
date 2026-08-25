use std::io;

#[cfg(target_os = "windows")]
pub(crate) fn open_url(url: &str) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn open_url(url: &str) -> io::Result<()> {
    webbrowser::open(url).map_err(io::Error::other)
}
