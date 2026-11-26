use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::{self, BufReader, BufWriter, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, Ordering}, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

pub const PICKS: [(&str, &str); 3] = [("field-notes", "Field notes"), ("color", "Color"), ("worldmaking", "Worldmaking")];
const API: &str = "https://api.are.na/v3";
const LIBRARY_LIMIT: usize = 12;
const CHANNEL_FRESH_SECS: u64 = 300;
const JSON_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Channel {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub owner: Owner,
    pub description: Option<RichText>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Owner {
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RichText {
    #[serde(default)]
    pub plain: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Entry {
    pub id: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: Option<String>,
    pub slug: Option<String>,
    pub description: Option<RichText>,
    pub content: Option<RichText>,
    pub source: Option<Source>,
    pub attachment: Option<Attachment>,
    pub image: Option<Preview>,
    pub embed: Option<Embed>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Preview {
    pub alt_text: Option<String>,
    pub small: Option<Rendition>,
    pub medium: Option<Rendition>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Rendition {
    pub src: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Source {
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Attachment {
    pub url: Option<String>,
    pub src: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Embed {
    pub source_url: Option<String>,
    pub url: Option<String>,
}

impl Entry {
    pub fn is_channel(&self) -> bool {
        self.kind == "Channel"
    }

    pub fn key(&self) -> (bool, u64) {
        (self.is_channel(), self.id)
    }

    pub fn title(&self) -> &str {
        self.title.as_deref().filter(|value| !value.trim().is_empty()).unwrap_or(match self.kind.as_str() {
            "Image" => "Untitled image",
            "Text" => "Untitled text",
            "Channel" => "Untitled channel",
            "Link" => "Untitled link",
            _ => "Untitled block",
        })
    }

    pub fn text(&self) -> &str {
        [&self.content, &self.description].into_iter().filter_map(Option::as_ref)
            .map(|value| value.plain.as_str()).find(|value| !value.trim().is_empty()).unwrap_or("")
    }

    pub fn image_url(&self, detail: bool) -> Option<&str> {
        let image = self.image.as_ref()?;
        let full = || image.medium.as_ref().and_then(|value| value.src.as_deref());
        let small = || image.small.as_ref().and_then(|value| value.src.as_deref());
        if detail { full().or_else(small) } else { small() }
    }

    pub fn web_url(&self) -> String {
        if self.is_channel() && let Some(slug) = self.slug.as_deref().filter(|slug| valid_slug(slug)) {
            channel_url(slug)
        } else {
            format!("https://www.are.na/block/{}", self.id)
        }
    }

    pub fn source_url(&self) -> Option<Url> {
        let source = self.source.as_ref();
        let attachment = self.attachment.as_ref();
        let embed = self.embed.as_ref();
        [
            source.and_then(|value| value.url.as_deref()),
            attachment.and_then(|value| value.url.as_deref()),
            attachment.and_then(|value| value.src.as_deref()),
            embed.and_then(|value| value.source_url.as_deref()),
            embed.and_then(|value| value.url.as_deref()),
        ].into_iter().flatten().find_map(web_url)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Page<T> {
    pub data: Vec<T>,
    pub meta: Metadata,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub total_count: usize,
    pub next_page: Option<u32>,
}

impl Metadata {
    pub fn after(&self, requested: u32) -> Option<u32> {
        self.next_page.filter(|&next| next > requested)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub channel: Channel,
    pub page: Page<Entry>,
    saved_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Recent {
    pub slug: String,
    pub title: String,
}

#[derive(Default, Deserialize, Serialize)]
struct Library {
    entries: Vec<Snapshot>,
}

impl Library {
    fn summaries(&self) -> Vec<Recent> {
        self.entries.iter().map(|entry| Recent {
            slug: entry.channel.slug.clone(),
            title: entry.channel.title.clone(),
        }).collect()
    }

    fn remember(&mut self, snapshot: Snapshot) -> bool {
        if write_json(io::sink(), &snapshot, JSON_LIMIT - 14).is_err() {
            return false;
        }
        self.forget(&snapshot.channel.slug);
        self.entries.insert(0, snapshot);
        self.entries.truncate(LIBRARY_LIMIT);
        true
    }

    fn touch(&mut self, slug: &str) -> bool {
        let Some(index) = self.entries.iter().position(|entry| entry.channel.slug == slug) else {
            return false;
        };
        if index == 0 { return false; }
        let entry = self.entries.remove(index);
        self.entries.insert(0, entry);
        true
    }

    fn forget(&mut self, slug: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.channel.slug != slug);
        self.entries.len() != before
    }
}

pub enum Request {
    Open { generation: u64, slug: String, force: bool },
    More { generation: u64, slug: String, page: u32 },
    Connections { generation: u64, selection: u64, id: u64, page: u32 },
}

pub enum Event {
    Library(Vec<Recent>),
    Cached(u64, Snapshot),
    Opened(u64, Result<Snapshot, Failure>),
    More(u64, u32, Result<Page<Entry>, Failure>),
    Connections(u64, u64, u32, Result<Page<Channel>, Failure>),
}

#[derive(Debug)]
pub struct Failure {
    pub code: Option<u16>,
    pub message: &'static str,
}

impl Failure {
    pub fn unavailable(&self) -> bool {
        matches!(self.code, Some(401 | 403 | 404))
    }
}

pub struct Client {
    requests: mpsc::Sender<Request>,
    generation: Arc<AtomicU64>,
    selection: Arc<AtomicU64>,
}

impl Client {
    pub fn spawn(token: Option<String>, cache: Option<PathBuf>, deliver: impl Fn(Event) + Send + 'static) -> Self {
        let generation = Arc::new(AtomicU64::new(0));
        let active = generation.clone();
        let selection = Arc::new(AtomicU64::new(0));
        let selected = selection.clone();
        let (requests, incoming) = mpsc::channel();
        std::thread::spawn(move || {
            let agent = agent(10);
            let mut library = cache.as_deref().map(load_library).unwrap_or_default();
            let mut recents = library.summaries();
            deliver(Event::Library(recents.clone()));
            for request in incoming {
                let generation = match &request {
                    Request::Open { generation, .. } | Request::More { generation, .. }
                    | Request::Connections { generation, .. } => *generation,
                };
                if active.load(Ordering::Relaxed) != generation { continue; }
                match request {
                    Request::Open { slug, force, .. } => {
                        if !force && let Some(index) = library.entries.iter().position(|entry| entry.channel.slug == slug) {
                            let snapshot = library.entries[index].clone();
                            if now().saturating_sub(snapshot.saved_at) < CHANNEL_FRESH_SECS {
                                deliver(Event::Opened(generation, Ok(snapshot)));
                                if index != 0 {
                                    if let Some(updated) = cache.as_deref().and_then(|path| update_library(path, |items| items.touch(&slug)).ok()) {
                                        library = updated;
                                        deliver(Event::Library(library.summaries()));
                                    }
                                }
                                continue;
                            }
                            deliver(Event::Cached(generation, snapshot));
                        }
                        let channel = get::<Channel>(&agent, token.as_deref(), &format!("/channels/{slug}"));
                        if active.load(Ordering::Relaxed) != generation { continue; }
                        let result = channel.and_then(|channel| Ok(Snapshot {
                            page: contents(&agent, token.as_deref(), &channel.slug, 1)?,
                            channel,
                            saved_at: now(),
                        }));
                        if active.load(Ordering::Relaxed) != generation { continue; }
                        let snapshot = if cache.is_some() { result.as_ref().ok().cloned() } else { None };
                        let summary = result.as_ref().ok().map(|item| Recent {
                            slug: item.channel.slug.clone(), title: item.channel.title.clone(),
                        });
                        let unavailable = result.as_ref().is_err_and(Failure::unavailable);
                        deliver(Event::Opened(generation, result));
                        if let Some(cache) = cache.as_deref() {
                            if let Ok(updated) = update_library(cache, |items| {
                                if let Some(snapshot) = snapshot { items.remember(snapshot) }
                                else { unavailable && items.forget(&slug) }
                            }) {
                                library = updated;
                                deliver(Event::Library(library.summaries()));
                            }
                        } else if let Some(summary) = summary {
                            recents.retain(|entry| entry.slug != summary.slug);
                            recents.insert(0, summary);
                            recents.truncate(LIBRARY_LIMIT);
                            deliver(Event::Library(recents.clone()));
                        } else if unavailable {
                            recents.retain(|entry| entry.slug != slug);
                            deliver(Event::Library(recents.clone()));
                        }
                    }
                    Request::More { slug, page, .. } => {
                        let result = contents(&agent, token.as_deref(), &slug, page);
                        if active.load(Ordering::Relaxed) != generation { continue; }
                        let unavailable = result.as_ref().is_err_and(Failure::unavailable);
                        deliver(Event::More(generation, page, result));
                        if unavailable {
                            if let Some(cache) = cache.as_deref() {
                                if let Ok(updated) = update_library(cache, |items| items.forget(&slug)) {
                                    library = updated;
                                    deliver(Event::Library(library.summaries()));
                                }
                            } else {
                                recents.retain(|entry| entry.slug != slug);
                                deliver(Event::Library(recents.clone()));
                            }
                        }
                    }
                    Request::Connections { id, page, selection, .. } => {
                        if selected.load(Ordering::Relaxed) != selection { continue; }
                        let result = get(&agent, token.as_deref(), &format!("/blocks/{id}/connections?per=16&page={page}"));
                        if active.load(Ordering::Relaxed) == generation && selected.load(Ordering::Relaxed) == selection {
                            deliver(Event::Connections(generation, selection, page, result));
                        }
                    }
                }
            }
        });
        Self { requests, generation, selection }
    }

    pub fn set_generation(&self, generation: u64) {
        self.generation.store(generation, Ordering::Relaxed);
    }

    pub fn set_selection(&self, selection: u64) {
        self.selection.store(selection, Ordering::Relaxed);
    }

    pub fn send(&self, request: Request) {
        let _ = self.requests.send(request);
    }
}

fn contents(agent: &ureq::Agent, token: Option<&str>, slug: &str, page: u32) -> Result<Page<Entry>, Failure> {
    if !valid_slug(slug) {
        return Err(Failure { code: None, message: "Are.na returned an invalid channel address." });
    }
    get(agent, token, &format!("/channels/{slug}/contents?per=36&page={page}"))
}

pub fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .user_agent(concat!("ContactSheet/", env!("CARGO_PKG_VERSION")))
        .max_redirects(0)
        .build()
        .into()
}

fn get<T: DeserializeOwned>(agent: &ureq::Agent, token: Option<&str>, path: &str) -> Result<T, Failure> {
    let mut request = agent.get(format!("{API}{path}")).header("Accept", "application/json");
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.call().map_err(|error| {
        let code = if let ureq::Error::StatusCode(code) = error { Some(code) } else { None };
        let message = match code {
            Some(401 | 403) if token.is_some() => "Access denied. Check your Are.na token and channel permissions.",
            Some(401 | 403) => "This channel requires access. Launch with an Are.na token to open private channels.",
            Some(404) => "Channel or block not found. Check the address.",
            Some(429) => "Are.na is rate limiting requests. Try again in a minute.",
            Some(_) => "Are.na couldn’t complete the request. Try again.",
            None => "Can’t reach Are.na. Check your connection and try again.",
        };
        Failure { code, message }
    })?;
    serde_json::from_reader(response.body_mut().with_config().limit(JSON_LIMIT).reader())
        .map_err(|_| Failure { code: None, message: "Couldn’t read the response from Are.na. Try again." })
}

pub fn channel_slug(input: &str) -> Option<String> {
    let input = input.trim();
    if valid_slug(input) { return Some(input.to_ascii_lowercase()); }
    let address = if input.starts_with("are.na/") || input.starts_with("www.are.na/") { format!("https://{input}") } else { input.to_owned() };
    let url = web_url(&address)?;
    if !matches!(url.host_str(), Some("are.na" | "www.are.na")) { return None; }
    let mut parts = url.path().trim_matches('/').split('/');
    let owner = parts.next()?;
    let slug = parts.next()?;
    if parts.next().is_some() || !valid_slug(owner) || !valid_slug(slug)
        || matches!(owner, "block" | "feed" | "search" | "settings" | "editorial" | "developers" | "group" | "user") {
        return None;
    }
    Some(slug.to_ascii_lowercase())
}

fn valid_slug(value: &str) -> bool {
    !value.is_empty() && value.len() <= 200 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn web_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none()).then_some(url)
}

pub fn channel_url(slug: &str) -> String {
    format!("https://www.are.na/channel/{slug}")
}

pub fn cache_dir() -> Option<PathBuf> {
    let root = env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(PathBuf::from).filter(|path| path.is_absolute()).map(|home| home.join(".cache")))?;
    let path = root.join("contact-sheet");
    private_dir(&path).ok()?;
    Some(path)
}

fn owned_path(meta: &fs::Metadata) -> bool {
    // SAFETY: geteuid takes no arguments and has no memory requirements.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && owned_path(&meta) { Ok(()) } else { Err(io::ErrorKind::PermissionDenied.into()) }
}

pub fn open_cache_file(path: &Path) -> io::Result<fs::File> {
    let file = fs::File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let meta = file.metadata()?;
    if meta.is_file() && owned_path(&meta) { Ok(file) } else { Err(io::ErrorKind::PermissionDenied.into()) }
}

fn load_library(cache: &Path) -> Library {
    let read = || -> Option<Library> {
        let file = open_cache_file(&cache.join("channels-v1.json")).ok()?;
        if file.metadata().ok()?.len() > JSON_LIMIT { return None; }
        serde_json::from_reader(BufReader::new(file.take(JSON_LIMIT))).ok()
    };
    let mut library = read().unwrap_or_default();
    library.entries.truncate(LIBRARY_LIMIT);
    library
}

fn update_library(cache: &Path, change: impl FnOnce(&mut Library) -> bool) -> io::Result<Library> {
    private_dir(cache)?;
    let lock = fs::File::options().read(true).write(true).create(true).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(cache.join("channels-v1.lock"))?;
    let meta = lock.metadata()?;
    if !meta.is_file() || !owned_path(&meta) { return Err(io::ErrorKind::PermissionDenied.into()); }
    lock.lock()?;
    let mut library = load_library(cache);
    if change(&mut library) {
        loop {
            let result = atomic_write(&cache.join("channels-v1.json"), |file| {
                write_json(BufWriter::new(file), &library, JSON_LIMIT)
            });
            match result {
                Err(error) if error.kind() == io::ErrorKind::FileTooLarge && library.entries.pop().is_some() => continue,
                other => { other?; break; }
            }
        }
    }
    Ok(library)
}

fn write_json<W: Write>(writer: W, value: &impl Serialize, limit: u64) -> io::Result<()> {
    struct Bounded<W>(W, u64);
    impl<W: Write> Write for Bounded<W> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() as u64 > self.1 { return Err(io::ErrorKind::FileTooLarge.into()); }
            let written = self.0.write(bytes)?;
            self.1 -= written as u64;
            Ok(written)
        }
        fn flush(&mut self) -> io::Result<()> { self.0.flush() }
    }
    let mut writer = Bounded(writer, limit);
    serde_json::to_writer(&mut writer, value).map_err(io::Error::from)?;
    writer.flush()
}

pub fn atomic_write(path: &Path, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> io::Result<()> {
    static TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    private_dir(parent)?;
    let tmp = parent.join(format!(".{}-{}.tmp", std::process::id(), TEMP_ID.fetch_add(1, Ordering::Relaxed)));
    let mut file = fs::File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| {
        write(&mut file)?;
        file.flush()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[cfg(test)]
mod tests;
