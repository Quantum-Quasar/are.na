use crate::arena;
use image::{ImageReader, Limits};
use slint::{Image, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::{HashSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufReader, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
};

const DISK_SLOTS: u64 = 192;
const THUMB_BYTES: u64 = 512 * 1024;
const THUMB_DOWNLOAD_BYTES: u64 = 1024 * 1024;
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
    pub outcome: Outcome,
}

pub enum Outcome {
    Ready(Pixels),
    Failed,
    Obsolete,
}

pub enum Pixels {
    Rgb(SharedPixelBuffer<Rgb8Pixel>),
    Rgba(SharedPixelBuffer<Rgba8Pixel>),
}

impl Pixels {
    pub fn into_image(self) -> Image {
        match self {
            Self::Rgb(pixels) => Image::from_rgb8(pixels),
            Self::Rgba(pixels) => Image::from_rgba8(pixels),
        }
    }
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Job>,
    wanted: HashSet<Key>,
    running: HashSet<Key>,
    stopped: bool,
}

pub struct Workers(Arc<(Mutex<Queue>, Condvar)>);

impl Workers {
    pub fn spawn(disk: Option<PathBuf>, deliver: impl Fn(Finished) + Send + Sync + 'static) -> Self {
        let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let deliver = Arc::new(deliver);
        let agent = arena::agent(7);
        let disk = disk.map(|path| path.join("thumbs-v1")).filter(|path| arena::private_dir(path).is_ok());
        for _ in 0..3 {
            let shared = shared.clone();
            let deliver = deliver.clone();
            let agent = agent.clone();
            let disk = disk.clone();
            std::thread::spawn(move || {
                let (queue, ready) = &*shared;
                while let Some(job) = take(queue, ready) {
                    let wanted = || queue.lock().unwrap().wanted.contains(&job.key);
                    let outcome = load(&agent, disk.as_deref(), &job, wanted);
                    let mut queue = queue.lock().unwrap();
                    if !queue.wanted.contains(&job.key) {
                        queue.running.remove(&job.key);
                    } else {
                        drop(queue);
                        deliver(Finished { key: job.key, outcome });
                    }
                }
            });
        }
        Self(shared)
    }

    pub fn schedule(&self, jobs: Vec<Job>) {
        let (queue, ready) = &*self.0;
        let mut queue = queue.lock().unwrap();
        queue.pending.clear();
        queue.wanted.clear();
        for job in jobs {
            if !queue.wanted.insert(job.key) { continue; }
            if !queue.running.contains(&job.key) { queue.pending.push_back(job); }
        }
        ready.notify_all();
    }

    pub fn acknowledge(&self, key: Key) {
        let (queue, _) = &*self.0;
        queue.lock().unwrap().running.remove(&key);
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

fn load(agent: &ureq::Agent, disk: Option<&Path>, job: &Job, wanted: impl Fn() -> bool) -> Outcome {
    let mut obsolete = false;
    let mut check = || {
        let keep = wanted();
        obsolete |= !keep;
        keep
    };
    match load_pixels(agent, disk, job, &mut check) {
        Some(pixels) => Outcome::Ready(pixels),
        None if obsolete => Outcome::Obsolete,
        None => Outcome::Failed,
    }
}

fn load_pixels(agent: &ureq::Agent, disk: Option<&Path>, job: &Job, wanted: &mut impl FnMut() -> bool) -> Option<Pixels> {
    if job.url.len() > 16 * 1024 { return None; }
    let url = arena::web_url(&job.url)?;
    if url.scheme() != "https" || !matches!(url.host_str(), Some("images.are.na" | "d2w9rnfcy7mm78.cloudfront.net")) || url.port().is_some() {
        return None;
    }
    let preview = job.key.preview;
    let slot = disk.map(|path| {
        let mut hasher = DefaultHasher::new();
        job.url.hash(&mut hasher);
        path.join((hasher.finish() % DISK_SLOTS).to_string())
    });
    if let Some(bytes) = slot.as_deref().and_then(|path| read_cached(path, &job.url)) {
        if !wanted() { return None; }
        if let Some(image) = decode(&bytes, preview) { return Some(image); }
    }
    if !wanted() { return None; }
    let mut response = agent.get(url.as_str()).call().ok()?;
    let mut bytes = Vec::new();
    let limit = if preview { PREVIEW_BYTES } else { THUMB_DOWNLOAD_BYTES };
    response.body_mut().with_config().limit(limit).reader().read_to_end(&mut bytes).ok()?;
    if !wanted() { return None; }
    let pixels = decode(&bytes, preview)?;
    if let Some(path) = slot.filter(|_| !preview && bytes.len() as u64 <= THUMB_BYTES) {
        let _ = arena::atomic_write(&path, |file| {
            writeln!(file, "{}", job.url)?;
            file.write_all(&bytes)
        });
    }
    Some(pixels)
}

fn read_cached(path: &Path, url: &str) -> Option<Vec<u8>> {
    let mut reader = BufReader::new(arena::open_cache_file(path).ok()?.take(THUMB_BYTES + url.len() as u64 + 1));
    let mut header = vec![0; url.len() + 1];
    reader.read_exact(&mut header).ok()?;
    if header.pop() != Some(b'\n') || header != url.as_bytes() { return None; }
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn decode(bytes: &[u8], preview: bool) -> Option<Pixels> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    let (max_dimension, max_alloc, size) = if preview { (2048, 32, 1120) } else { (1024, 8, 320) };
    limits.max_image_width = Some(max_dimension);
    limits.max_image_height = Some(max_dimension);
    limits.max_alloc = Some(max_alloc * 1024 * 1024);
    reader.limits(limits);
    let mut decoded = reader.decode().ok()?;
    if decoded.width().max(decoded.height()) > size { decoded = decoded.thumbnail(size, size); }
    if decoded.color().has_alpha() {
        let rgba = decoded.into_rgba8();
        Some(Pixels::Rgba(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height())))
    } else {
        let rgb = decoded.into_rgb8();
        Some(Pixels::Rgb(SharedPixelBuffer::clone_from_slice(rgb.as_raw(), rgb.width(), rgb.height())))
    }
}

#[cfg(test)]
mod tests;
