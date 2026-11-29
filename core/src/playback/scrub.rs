use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use anyhow::Result;

use crate::Time;
use crate::ffmpeg::frames::{VideoFrame, extract_frame};

struct Request {
    seq: u64,
    path: PathBuf,
    at: Time,
    size: (u32, u32),
}

/// Decodes single frames on a worker thread. Only the most recent request is
/// served, so dragging the playhead never builds up a backlog.
pub struct Scrubber {
    slot: Arc<(Mutex<Option<Request>>, Condvar)>,
}

impl Scrubber {
    pub fn new(on_frame: impl Fn(u64, Result<VideoFrame>) + Send + 'static) -> Self {
        let slot: Arc<(Mutex<Option<Request>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let worker = slot.clone();
        thread::Builder::new()
            .name("ken-scrub".into())
            .spawn(move || {
                loop {
                    let req = {
                        let (lock, cv) = &*worker;
                        let mut guard = lock.lock().unwrap();
                        while guard.is_none() {
                            guard = cv.wait(guard).unwrap();
                        }
                        guard.take().unwrap()
                    };
                    let res = extract_frame(&req.path, req.at, req.size.0, req.size.1);
                    on_frame(req.seq, res);
                }
            })
            .expect("spawn scrub worker");
        Self { slot }
    }

    /// Request the frame at source time `at` of `path`.
    pub fn request(&self, seq: u64, path: PathBuf, at: Time, size: (u32, u32)) {
        let (lock, cv) = &*self.slot;
        *lock.lock().unwrap() = Some(Request { seq, path, at, size });
        cv.notify_one();
    }
}
