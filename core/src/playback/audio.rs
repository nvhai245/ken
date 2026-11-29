use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::Time;
use crate::ffmpeg::frames::PcmStream;
use crate::model::NUM_TRACKS;

/// Per-track linear gain (f32 bits), updated live from the UI.
pub type Gains = Arc<[AtomicU32; NUM_TRACKS]>;

pub fn new_gains() -> Gains {
    Arc::new(std::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())))
}

#[derive(Clone, Debug)]
pub struct MixClip {
    pub track: usize,
    pub path: PathBuf,
    pub start: Time,
    pub src_in: Time,
    pub duration: Time,
}

const CHANNELS: usize = 2;
const BLOCK: usize = 1024;

/// Stereo samples waiting to be played.
type Queue = Arc<Mutex<VecDeque<f32>>>;

pub struct AudioOutput {
    _stream: cpal::Stream,
    rate: u32,
    frames_played: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl AudioOutput {
    pub fn start(clips: Vec<MixClip>, from: Time, gains: Gains) -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow!("no audio output device"))?;
        let supported = device.default_output_config().context("no default audio config")?;
        let format = supported.sample_format();
        let config = supported.config();
        let rate = config.sample_rate;

        let queue: Queue = Arc::new(Mutex::new(VecDeque::with_capacity(rate as usize)));
        let frames_played = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, queue.clone(), frames_played.clone()),
            SampleFormat::I16 => build::<i16>(&device, &config, queue.clone(), frames_played.clone()),
            SampleFormat::U16 => build::<u16>(&device, &config, queue.clone(), frames_played.clone()),
            SampleFormat::I32 => build::<i32>(&device, &config, queue.clone(), frames_played.clone()),
            other => Err(anyhow!("unsupported sample format {other:?}")),
        }?;

        {
            let (queue, stop) = (queue.clone(), stop.clone());
            thread::Builder::new()
                .name("ken-mixer".into())
                .spawn(move || mixer(clips, from, rate, gains, queue, stop))?;
        }
        stream.play().context("could not start audio")?;
        Ok(Self {
            _stream: stream,
            rate,
            frames_played,
            stop,
        })
    }

    /// Time of audio actually played since `start`.
    pub fn elapsed(&self) -> Time {
        Time::from_samples(self.frames_played.load(Ordering::Relaxed) as i64, self.rate)
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    queue: Queue,
    frames_played: Arc<AtomicU64>,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let out_channels = config.channels as usize;
    let stream = device.build_output_stream::<T, _, _>(
        *config,
        move |data: &mut [T], _| {
            let frames = data.len() / out_channels;
            let mut q = queue.lock().unwrap();
            let available = (q.len() / CHANNELS).min(frames);
            for (i, frame) in data.chunks_mut(out_channels).enumerate() {
                let (l, r) = if i < available {
                    (q.pop_front().unwrap_or(0.0), q.pop_front().unwrap_or(0.0))
                } else {
                    (0.0, 0.0)
                };
                match out_channels {
                    1 => frame[0] = T::from_sample((l + r) * 0.5),
                    _ => {
                        frame[0] = T::from_sample(l);
                        frame[1] = T::from_sample(r);
                        for s in &mut frame[2..] {
                            *s = T::from_sample(0.0);
                        }
                    }
                }
            }
            drop(q);
            frames_played.fetch_add(available as u64, Ordering::Relaxed);
        },
        |e| log::error!("audio output error: {e}"),
        None,
    )?;
    Ok(stream)
}

struct Active {
    clip: MixClip,
    start_f: i64,
    end_f: i64,
    stream: Option<PcmStream>,
    done: bool,
}

fn mixer(clips: Vec<MixClip>, from: Time, rate: u32, gains: Gains, queue: Queue, stop: Arc<AtomicBool>) {
    let mut pos = from.to_samples(rate);
    let target = (rate / 4) as usize * CHANNELS; // keep ~250 ms queued
    let prefetch = (rate / 2) as i64;
    let mut actives: Vec<Active> = clips
        .into_iter()
        .map(|clip| {
            let start_f = clip.start.to_samples(rate);
            let end_f = (clip.start + clip.duration).to_samples(rate);
            Active {
                clip,
                start_f,
                end_f,
                stream: None,
                done: false,
            }
        })
        .filter(|a| a.end_f > pos)
        .collect();

    let mut tmp = vec![0f32; BLOCK * CHANNELS];
    while !stop.load(Ordering::Relaxed) {
        if queue.lock().unwrap().len() >= target {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let block_end = pos + BLOCK as i64;
        let mut mix = vec![0f32; BLOCK * CHANNELS];
        for a in actives.iter_mut().filter(|a| !a.done) {
            if a.end_f <= pos {
                a.stream = None;
                a.done = true;
                continue;
            }
            if a.stream.is_none() && a.start_f - pos < prefetch {
                let skip = Time::from_samples((pos - a.start_f).max(0), rate);
                let spawned = PcmStream::spawn(
                    &a.clip.path,
                    a.clip.src_in + skip,
                    a.clip.duration - skip,
                    rate,
                    CHANNELS as u16,
                );
                match spawned {
                    Ok(s) => a.stream = Some(s),
                    Err(e) => {
                        log::error!("audio decode failed: {e:#}");
                        a.done = true;
                        continue;
                    }
                }
            }
            if a.start_f >= block_end {
                continue;
            }
            let off = (a.start_f - pos).max(0) as usize;
            let n = ((a.end_f - pos).min(BLOCK as i64) as usize).saturating_sub(off);
            if n == 0 {
                continue;
            }
            let Some(stream) = a.stream.as_mut() else { continue };
            let buf = &mut tmp[..n * CHANNELS];
            stream.read(buf, Duration::from_secs(2));
            let gain = f32::from_bits(gains[a.clip.track].load(Ordering::Relaxed));
            for (dst, src) in mix[off * CHANNELS..(off + n) * CHANNELS].iter_mut().zip(buf.iter()) {
                *dst += src * gain;
            }
        }
        for s in &mut mix {
            *s = s.clamp(-1.0, 1.0);
        }
        queue.lock().unwrap().extend(mix);
        pos = block_end;
    }
}
