use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, Ordering}, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

pub const PICKS: [(&str, &str); 3] = [("field-notes", "Field notes"), ("color", "Color"), ("worldmaking", "Worldmaking")];
const API: &str = "https://api.are.na/v3";
const LIBRARY_LIMIT: usize = 12;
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

impl Entry {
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
        if self.kind == "Channel" && let Some(slug) = self.slug.as_deref() {
            channel_url(slug)
        } else {
            format!("https://www.are.na/block/{}", self.id)
        }
    }

    pub fn source_url(&self) -> Option<&str> {
        self.source.as_ref().and_then(|value| value.url.as_deref())
            .or_else(|| self.attachment.as_ref().and_then(|value| value.src.as_deref().or(value.url.as_deref())))
            .filter(|url| web_url(url).is_some())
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

    fn remember(&mut self, snapshot: Snapshot) {
        self.entries.retain(|entry| entry.channel.slug != snapshot.channel.slug);
        self.entries.insert(0, snapshot);
        self.entries.truncate(LIBRARY_LIMIT);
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
    More(u64, Result<Page<Entry>, Failure>),
    Connections(u64, u64, Result<Page<Channel>, Failure>),
}

#[derive(Debug)]
pub struct Failure {
    pub code: Option<u16>,
    pub message: &'static str,
}

pub struct Client {
    requests: mpsc::Sender<Request>,
    pub generation: Arc<AtomicU64>,
}

impl Client {
    pub fn spawn(token: Option<String>, cache: Option<PathBuf>, deliver: impl Fn(Event) + Send + 'static) -> Self {
        let generation = Arc::new(AtomicU64::new(0));
        let active = generation.clone();
        let (requests, incoming) = mpsc::channel();
        std::thread::spawn(move || {
            let agent = agent(10);
            let mut library: Library = cache.as_deref().and_then(|path| {
                let file = fs::File::open(path.join("channels-v1.json")).ok()?;
                serde_json::from_reader(file.take(JSON_LIMIT)).ok()
            }).unwrap_or_default();
            deliver(Event::Library(library.summaries()));
            for request in incoming {
                let generation = match &request {
                    Request::Open { generation, .. } | Request::More { generation, .. }
                    | Request::Connections { generation, .. } => *generation,
                };
                if active.load(Ordering::Relaxed) != generation { continue; }
                match request {
                    Request::Open { slug, force, .. } => {
                        let cached = library.entries.iter().find(|entry| entry.channel.slug == slug);
                        if !force && let Some(snapshot) = cached {
                            if token.is_none() && now().saturating_sub(snapshot.saved_at) < 300 {
                                let snapshot = snapshot.clone();
                                library.remember(snapshot.clone());
                                save_library(cache.as_deref(), &library);
                                deliver(Event::Library(library.summaries()));
                                deliver(Event::Opened(generation, Ok(snapshot)));
                                continue;
                            }
                            deliver(Event::Cached(generation, snapshot.clone()));
                        }
                        let result = get::<Channel>(&agent, token.as_deref(), &format!("/channels/{slug}"))
                            .and_then(|channel| Ok(Snapshot {
                                page: contents(&agent, token.as_deref(), &channel.slug, 1)?,
                                channel,
                                saved_at: now(),
                            }));
                        if active.load(Ordering::Relaxed) != generation { continue; }
                        if let Ok(snapshot) = &result {
                            library.remember(snapshot.clone());
                            save_library(cache.as_deref(), &library);
                            deliver(Event::Library(library.summaries()));
                        } else if matches!(&result, Err(Failure { code: Some(401 | 403 | 404), .. })) {
                            library.entries.retain(|entry| entry.channel.slug != slug);
                            save_library(cache.as_deref(), &library);
                            deliver(Event::Library(library.summaries()));
                        }
                        deliver(Event::Opened(generation, result));
                    }
                    Request::More { slug, page, .. } => deliver(Event::More(generation, contents(&agent, token.as_deref(), &slug, page))),
                    Request::Connections { id, page, selection, .. } => deliver(Event::Connections(generation, selection,
                        get(&agent, token.as_deref(), &format!("/blocks/{id}/connections?per=16&page={page}")))),
                }
            }
        });
        Self { requests, generation }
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
    env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()).map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(PathBuf::from).map(|home| home.join(".cache")))
        .map(|path| path.join("contact-sheet"))
}

fn save_library(cache: Option<&Path>, library: &Library) {
    let Some(path) = cache else { return; };
    let _ = atomic_write(&path.join("channels-v1.json"), |file| serde_json::to_writer(file, library).map_err(io::Error::other));
}

pub fn atomic_write(path: &Path, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> io::Result<()> {
    static TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".{}-{}.tmp", std::process::id(), TEMP_ID.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut file = fs::File::options().write(true).create_new(true).open(&tmp)?;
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
