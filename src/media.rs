use crate::arena;
use image::{ImageReader, Limits};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufRead, BufReader, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
};

const DISK_SLOTS: u64 = 192;
const THUMB_BYTES: u64 = 512 * 1024;
const PREVIEW_BYTES: u64 = 6 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Key {
    pub epoch: u64,
    pub index: usize,
    pub preview: bool,
}

pub struct Job {
    pub key: Key,
    pub url: String,
}

pub struct Finished {
    pub key: Key,
    pub pixels: Option<SharedPixelBuffer<Rgba8Pixel>>,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Job>,
    running: HashSet<Key>,
    stopped: bool,
}

pub struct Workers(Arc<(Mutex<Queue>, Condvar)>);

impl Workers {
    pub fn spawn(disk: Option<PathBuf>, deliver: impl Fn(Finished) + Send + Sync + 'static) -> Self {
        let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let deliver = Arc::new(deliver);
        let agent = arena::agent(7);
        for _ in 0..3 {
            let shared = shared.clone();
            let deliver = deliver.clone();
            let agent = agent.clone();
            let disk = disk.clone();
            std::thread::spawn(move || {
                let (queue, ready) = &*shared;
                while let Some(job) = take(queue, ready) {
                    let pixels = load(&agent, disk.as_deref(), &job);
                    queue.lock().unwrap().running.remove(&job.key);
                    deliver(Finished { key: job.key, pixels });
                }
            });
        }
        Self(shared)
    }

    pub fn schedule(&self, jobs: Vec<Job>) {
        let (queue, ready) = &*self.0;
        let mut queue = queue.lock().unwrap();
        queue.pending.clear();
        for job in jobs {
            if !queue.running.contains(&job.key) { queue.pending.push_back(job); }
        }
        ready.notify_all();
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        let (queue, ready) = &*self.0;
        queue.lock().unwrap().stopped = true;
        ready.notify_all();
    }
}

fn take(queue: &Mutex<Queue>, ready: &Condvar) -> Option<Job> {
    let mut queue = ready.wait_while(queue.lock().unwrap(), |queue| !queue.stopped && queue.pending.is_empty()).unwrap();
    if queue.stopped { return None; }
    let job = queue.pending.pop_front()?;
    queue.running.insert(job.key);
    Some(job)
}

fn load(agent: &ureq::Agent, disk: Option<&Path>, job: &Job) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let url = arena::web_url(&job.url)?;
    if url.scheme() != "https" || !matches!(url.host_str(), Some("images.are.na" | "d2w9rnfcy7mm78.cloudfront.net")) || url.port().is_some() {
        return None;
    }
    let size = if job.key.preview { 1120 } else { 320 };
    let slot = disk.filter(|_| !job.key.preview).map(|path| {
        let mut hasher = DefaultHasher::new();
        job.url.hash(&mut hasher);
        path.join("thumbs-v1").join((hasher.finish() % DISK_SLOTS).to_string())
    });
    if let Some(bytes) = slot.as_deref().and_then(|path| read_cached(path, &job.url))
        && let Some(image) = decode(&bytes, size) {
        return Some(image);
    }
    let mut response = agent.get(url.as_str()).call().ok()?;
    let mut bytes = Vec::new();
    response.body_mut().with_config().limit(PREVIEW_BYTES).reader().read_to_end(&mut bytes).ok()?;
    let pixels = decode(&bytes, size)?;
    if let Some(path) = slot.filter(|_| bytes.len() as u64 <= THUMB_BYTES) {
        let _ = arena::atomic_write(&path, |file| {
            writeln!(file, "{}", job.url)?;
            file.write_all(&bytes)
        });
    }
    Some(pixels)
}

fn read_cached(path: &Path, url: &str) -> Option<Vec<u8>> {
    let mut reader = BufReader::new(fs::File::open(path).ok()?.take(THUMB_BYTES + url.len() as u64 + 1));
    let mut header = vec![0; url.len() + 1];
    reader.read_exact(&mut header).ok()?;
    if header.pop() != Some(b'\n') || header != url.as_bytes() { return None; }
    let mut bytes = Vec::new();
    reader.fill_buf().ok()?;
    reader.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn decode(bytes: &[u8], size: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut decoded = reader.decode().ok()?;
    if decoded.width().max(decoded.height()) > size { decoded = decoded.thumbnail(size, size); }
    let rgba = decoded.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}
