//! Child process helpers shared by every ffmpeg invocation.

use std::io::{BufRead, BufReader};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result};

use super::locate::tools;

/// A `Command` with platform defaults (no console window on Windows, no stdin).
pub fn command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// `ffmpeg -hide_banner -nostdin -loglevel error`.
pub fn ffmpeg() -> Result<Command> {
    let mut cmd = command(&tools()?.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
    Ok(cmd)
}

pub fn ffprobe() -> Result<Command> {
    let mut cmd = command(&tools()?.ffprobe);
    cmd.args(["-hide_banner", "-v", "error"]);
    Ok(cmd)
}

/// A child process that is killed when dropped.
pub struct ChildGuard {
    child: Child,
    stderr_tail: Arc<Mutex<Vec<String>>>,
}

impl ChildGuard {
    /// Spawn with stdout piped and stderr drained on a background thread (the
    /// last lines are kept for error reporting).
    pub fn spawn(mut cmd: Command) -> Result<Self> {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        log::debug!("spawn {:?}", cmd);
        let mut child = cmd.spawn().context("failed to start ffmpeg")?;
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = stderr_tail.clone();
            thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log::debug!("ffmpeg: {line}");
                    let mut tail = tail.lock().unwrap();
                    if tail.len() >= 20 {
                        tail.remove(0);
                    }
                    tail.push(line);
                }
            });
        }
        Ok(Self { child, stderr_tail })
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr_tail.lock().unwrap().join("\n")
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Deref for ChildGuard {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            self.kill();
        }
    }
}
