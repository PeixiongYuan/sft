use std::io::{self, Write, stdout};
use std::process::{Command, Stdio};

use crossterm::ExecutableCommand;
use crossterm::clipboard::CopyToClipboard;

/// Put `text` on the user's clipboard.
///
/// The OSC 52 escape reaches the clipboard of the machine the terminal runs on,
/// even when sft itself runs over SSH. Some terminals ignore it, so a native
/// clipboard tool gets the text too when there is one.
pub fn copy(text: &str) -> io::Result<()> {
    stdout().execute(CopyToClipboard::to_clipboard_from(text))?;
    for (program, args) in native_tools() {
        if run_tool(program, args, text).is_ok() {
            break;
        }
    }
    Ok(())
}

fn native_tools() -> Vec<(&'static str, &'static [&'static str])> {
    if cfg!(target_os = "macos") {
        return vec![("pbcopy", &[])];
    }
    let mut tools: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        tools.push(("wl-copy", &[]));
    }
    if std::env::var_os("DISPLAY").is_some() {
        tools.push(("xclip", &["-selection", "clipboard"]));
        tools.push(("xsel", &["--clipboard", "--input"]));
    }
    tools
}

fn run_tool(program: &str, args: &[&str], text: &str) -> io::Result<()> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if cfg!(target_os = "macos") {
        // pbcopy garbles non-ASCII text unless the locale says UTF-8.
        command.env("LC_ALL", "en_US.UTF-8");
    }
    let mut child = command.spawn()?;
    // Dropping stdin right after the write is what tells the tool to finish.
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(text.as_bytes()));
    let status = child.wait()?;
    written?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{program} exited with {status}")))
    }
}
