//! Decoding frames and PCM through ffmpeg child processes.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, sync_channel};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::proc::{self, ChildGuard};
use crate::Time;

/// Scale + letterbox any input into a `w`×`h` canvas (the shared compositing rule).
pub fn fit_filter(w: u32, h: u32) -> String {
    format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease,\
         pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1"
    )
}

/// An RGBA frame.
#[derive(Clone, Debug)]
pub struct VideoFrame {
    /// Timeline time at which this frame should be shown.
    pub pts: Time,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl VideoFrame {
    pub fn black(width: u32, height: u32) -> Self {
        let mut data = vec![0u8; (width * height * 4) as usize];
        for px in data.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Self {
            pts: Time::ZERO,
            width,
            height,
            data,
        }
    }
}

/// Decode a single RGBA frame at `at` (source time), letterboxed into `w`×`h`.
pub fn extract_frame(path: &Path, at: Time, w: u32, h: u32) -> Result<VideoFrame> {
    let mut cmd = proc::ffmpeg()?;
    cmd.arg("-ss")
        .arg(at.clamp_min(Time::ZERO).ffmpeg_arg())
        .arg("-i")
        .arg(path)
        .args(["-an", "-sn", "-frames:v", "1", "-vf"])
        .arg(format!("{},format=rgba", fit_filter(w, h)))
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
    let out = cmd.output().context("failed to run ffmpeg")?;
    let need = (w * h * 4) as usize;
    if out.stdout.len() < need {
        bail!("no frame at {at}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut data = out.stdout;
    data.truncate(need);
    Ok(VideoFrame {
        pts: Time::ZERO,
        width: w,
        height: h,
        data,
    })
}

/// Peak amplitudes (0.0 – 1.0) of the first audio stream, `per_sec` values per second.
pub fn waveform(path: &Path, per_sec: u32) -> Result<Vec<f32>> {
    const RATE: u32 = 8_000;
    let mut cmd = proc::ffmpeg()?;
    cmd.arg("-i")
        .arg(path)
        .args(["-vn", "-sn", "-ac", "1", "-ar"])
        .arg(RATE.to_string())
        .args(["-f", "f32le", "pipe:1"]);
    let mut child = ChildGuard::spawn(cmd)?;
    let mut stdout = child.stdout.take().context("no stdout")?;
    let bucket = (RATE / per_sec.max(1)) as usize;
    let mut peaks = Vec::new();
    let (mut peak, mut count) = (0f32, 0usize);
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = match stdout.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        carry.extend_from_slice(&buf[..n]);
        let whole = carry.len() / 4 * 4;
        for b in carry[..whole].as_chunks::<4>().0 {
            let s = f32::from_le_bytes([b[0], b[1], b[2], b[3]]).abs();
            peak = peak.max(s);
            count += 1;
            if count == bucket {
                peaks.push(peak.min(1.0));
                peak = 0.0;
                count = 0;
            }
        }
        carry.drain(..whole);
    }
    if count > 0 {
        peaks.push(peak.min(1.0));
    }
    Ok(peaks)
}

/// A continuous stream of RGBA frames for one clip.
pub struct VideoStream {
    _child: ChildGuard,
    rx: Receiver<VideoFrame>,
}

pub enum StreamPoll<T> {
    Ready(T),
    Pending,
    Finished,
}

impl VideoStream {
    /// Decode `duration` of `path` starting at source time `src_start`. Frame
    /// `n` is stamped `timeline_start + n / fps`.
    pub fn spawn(
        path: &Path,
        src_start: Time,
        duration: Time,
        timeline_start: Time,
        fps: f64,
        w: u32,
        h: u32,
    ) -> Result<Self> {
        let mut cmd = proc::ffmpeg()?;
        cmd.arg("-ss")
            .arg(src_start.clamp_min(Time::ZERO).ffmpeg_arg())
            .arg("-t")
            .arg(duration.ffmpeg_arg())
            .arg("-i")
            .arg(path)
            .args(["-an", "-sn", "-vf"])
            .arg(format!("fps={fps:.3},{},format=rgba", fit_filter(w, h)))
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
        let mut child = ChildGuard::spawn(cmd)?;
        let mut stdout = child.stdout.take().context("no stdout")?;
        let (tx, rx) = sync_channel::<VideoFrame>(4);
        let frame_len = (w * h * 4) as usize;
        thread::Builder::new().name("ken-video-reader".into()).spawn(move || {
            let mut n: i64 = 0;
            loop {
                let mut data = vec![0u8; frame_len];
                if stdout.read_exact(&mut data).is_err() {
                    break;
                }
                let pts = timeline_start + Time::from_secs_f64(n as f64 / fps);
                if tx
                    .send(VideoFrame {
                        pts,
                        width: w,
                        height: h,
                        data,
                    })
                    .is_err()
                {
                    break;
                }
                n += 1;
            }
        })?;
        Ok(Self { _child: child, rx })
    }

    pub fn poll(&self) -> StreamPoll<VideoFrame> {
        match self.rx.try_recv() {
            Ok(f) => StreamPoll::Ready(f),
            Err(TryRecvError::Empty) => StreamPoll::Pending,
            Err(TryRecvError::Disconnected) => StreamPoll::Finished,
        }
    }
}

/// Interleaved f32 PCM for one clip.
pub struct PcmStream {
    _child: ChildGuard,
    rx: Receiver<Vec<f32>>,
    pending: VecDeque<f32>,
    finished: bool,
}

impl PcmStream {
    pub fn spawn(path: &Path, src_start: Time, duration: Time, rate: u32, channels: u16) -> Result<Self> {
        let mut cmd = proc::ffmpeg()?;
        cmd.arg("-ss")
            .arg(src_start.clamp_min(Time::ZERO).ffmpeg_arg())
            .arg("-t")
            .arg(duration.ffmpeg_arg())
            .arg("-i")
            .arg(path)
            .args(["-vn", "-sn", "-f", "f32le", "-ac"])
            .arg(channels.to_string())
            .arg("-ar")
            .arg(rate.to_string())
            .arg("pipe:1");
        let mut child = ChildGuard::spawn(cmd)?;
        let mut stdout = child.stdout.take().context("no stdout")?;
        let (tx, rx) = sync_channel::<Vec<f32>>(16);
        thread::Builder::new().name("ken-pcm-reader".into()).spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            let mut carry: Vec<u8> = Vec::new();
            loop {
                let n = match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                carry.extend_from_slice(&buf[..n]);
                let whole = carry.len() / 4 * 4;
                let samples: Vec<f32> = carry[..whole]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect();
                carry.drain(..whole);
                if tx.send(samples).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            _child: child,
            rx,
            pending: VecDeque::new(),
            finished: false,
        })
    }

    /// Fill `out` with the next samples (silence once the stream has ended).
    /// Blocks until data is available, but never longer than `timeout` in total.
    pub fn read(&mut self, out: &mut [f32], timeout: Duration) {
        let mut filled = 0;
        let deadline = std::time::Instant::now() + timeout;
        while filled < out.len() {
            if let Some(s) = self.pending.pop_front() {
                out[filled] = s;
                filled += 1;
                continue;
            }
            if self.finished {
                break;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(chunk) => self.pending.extend(chunk),
                Err(RecvTimeoutError::Timeout) => {
                    log::warn!("audio decoder too slow, inserting silence");
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => self.finished = true,
            }
        }
        out[filled..].fill(0.0);
    }
}
