//! Running an export in the background with progress and cancellation.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result};

use super::graph::ExportPlan;
use crate::ffmpeg::locate::tools;
use crate::ffmpeg::proc::{self, ChildGuard};

#[derive(Clone, Debug, PartialEq)]
pub enum ExportEvent {
    /// 0.0 – 1.0
    Progress(f64),
    Finished(PathBuf),
    Cancelled,
    Failed(String),
}

pub struct ExportHandle {
    child: Arc<Mutex<ChildGuard>>,
    cancelled: Arc<AtomicBool>,
}

impl ExportHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.child.lock().unwrap().kill();
    }
}

/// Start exporting. `on_event` is called from a background thread.
pub fn start(
    plan: ExportPlan,
    output: PathBuf,
    on_event: impl Fn(ExportEvent) + Send + 'static,
) -> Result<ExportHandle> {
    let mut cmd = proc::command(&tools()?.ffmpeg);
    cmd.args(&plan.args);
    let mut child = ChildGuard::spawn(cmd).context("could not start ffmpeg")?;
    let stdout = child.stdout.take().context("no stdout")?;
    let child = Arc::new(Mutex::new(child));
    let cancelled = Arc::new(AtomicBool::new(false));

    let (child2, cancelled2) = (child.clone(), cancelled.clone());
    let total = plan.duration.micros().max(1) as f64;
    thread::Builder::new().name("ken-export".into()).spawn(move || {
        let mut last = -1.0;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let value = line
                .strip_prefix("out_time_us=")
                .or_else(|| line.strip_prefix("out_time_ms="));
            if let Some(us) = value.and_then(|v| v.trim().parse::<i64>().ok()) {
                let frac = (us as f64 / total).clamp(0.0, 1.0);
                if frac - last >= 0.002 {
                    last = frac;
                    on_event(ExportEvent::Progress(frac));
                }
            }
        }
        let mut guard = child2.lock().unwrap();
        let status = guard.wait();
        if cancelled2.load(Ordering::SeqCst) {
            let _ = std::fs::remove_file(&output);
            on_event(ExportEvent::Cancelled);
            return;
        }
        match status {
            Ok(s) if s.success() => {
                on_event(ExportEvent::Progress(1.0));
                on_event(ExportEvent::Finished(output));
            }
            Ok(_) => {
                // Give the stderr thread a moment to collect the final lines.
                thread::sleep(std::time::Duration::from_millis(100));
                let tail = guard.stderr_tail();
                let _ = std::fs::remove_file(&output);
                on_event(ExportEvent::Failed(if tail.is_empty() {
                    "ffmpeg failed".into()
                } else {
                    tail
                }));
            }
            Err(e) => on_event(ExportEvent::Failed(e.to_string())),
        }
    })?;

    Ok(ExportHandle { child, cancelled })
}
