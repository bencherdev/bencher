//! Open a URL in the reader's browser.

use std::{env, process::Stdio};

use tokio::process::{Child, Command};

use crate::outside::outside;

/// The command that opens a URL, as `xdg-open` and Python's `webbrowser` read it.
const BROWSER: &str = "BROWSER";

/// Whether there is a command to open a browser with. It can still fail to start.
pub fn is_there() -> bool {
    command().is_some()
}

/// Start the command that opens `url` in a browser, if there is one to start. With `BROWSER` set,
/// its command runs with the URL as its last argument; otherwise the platform's opener does, where
/// a display or local session can show it. The command may run as long as the browser does.
pub fn spawn(url: &str) -> Option<Child> {
    let mut command = command()?;
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().ok()
}

fn command() -> Option<Command> {
    if let Some(browser) = env::var(BROWSER)
        .ok()
        .filter(|browser| !browser.trim().is_empty())
    {
        let mut words = browser.split_whitespace();
        let mut command = Command::new(words.next()?);
        command.args(words);
        return Some(command);
    }
    platform()
}

/// The platform's own command, which reads nothing of the directory that the CLI runs in.
fn opener(program: &str) -> Command {
    let mut command = Command::new(program);
    command.current_dir(outside());
    command
}

#[cfg(target_os = "macos")]
fn platform() -> Option<Command> {
    // Over SSH, `open` would show the page on the far machine's screen.
    if env::var_os("SSH_CONNECTION").is_some() {
        return None;
    }
    Some(opener("open"))
}

#[cfg(target_os = "windows")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the other platforms may have no opener"
)]
fn platform() -> Option<Command> {
    let mut command = opener("rundll32");
    command.arg("url.dll,FileProtocolHandler");
    Some(command)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform() -> Option<Command> {
    if env::var_os("DISPLAY").is_none() && env::var_os("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    Some(opener("xdg-open"))
}
