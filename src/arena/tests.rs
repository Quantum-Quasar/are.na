use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

struct Cache(PathBuf);

impl Cache {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = env::temp_dir().join(format!("contact-sheet-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}

impl Drop for Cache {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn snapshot(slug: &str, text_size: usize) -> Snapshot {
    Snapshot {
        channel: Channel {
            slug: slug.into(), title: slug.into(), owner: Owner::default(),
            description: Some(RichText { plain: "x".repeat(text_size) }),
        },
        page: Page { data: Vec::new(), meta: Metadata { total_count: 0, next_page: None } },
        saved_at: now(),
    }
}

#[test]
fn cache_evicts_oldest_page_before_exceeding_its_read_limit() {
    let cache = Cache::new();
    let big = (JSON_LIMIT / 2 + 128) as usize;
    update_library(&cache.0, |items| items.remember(snapshot("old", big))).unwrap();
    update_library(&cache.0, |items| items.remember(snapshot("new", big))).unwrap();
    let saved = load_library(&cache.0);
    assert_eq!(saved.entries.iter().map(|item| item.channel.slug.as_str()).collect::<Vec<_>>(), ["new"]);
    assert_eq!(saved.entries[0].channel.description.as_ref().unwrap().plain.len(), big);
    update_library(&cache.0, |items| items.remember(snapshot("too-big", JSON_LIMIT as usize))).unwrap();
    assert_eq!(load_library(&cache.0).entries[0].channel.slug, "new");
}

#[test]
fn independent_cache_writers_merge_their_recent_channels() {
    let cache = Cache::new();
    std::thread::scope(|thread| {
        let path = &cache.0;
        thread.spawn(move || { update_library(path, |items| items.remember(snapshot("one", 256))).unwrap(); });
        thread.spawn(move || { update_library(path, |items| items.remember(snapshot("two", 256))).unwrap(); });
    });
    let library = load_library(&cache.0);
    let mut slugs: Vec<_> = library.entries.iter().map(|item| item.channel.slug.as_str()).collect();
    slugs.sort_unstable();
    assert_eq!(slugs, ["one", "two"]);
}

#[test]
fn cache_will_not_read_through_symlinks_or_use_writable_directories() {
    let cache = Cache::new();
    let outside = cache.0.join("outside");
    fs::write(&outside, b"not cache data").unwrap();
    let link = cache.0.join("channels-v1.json");
    symlink(&outside, &link).unwrap();
    assert!(open_cache_file(&link).is_err());
    assert!(open_cache_file(&cache.0).is_err());
    fs::set_permissions(&cache.0, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(private_dir(&cache.0).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn repeated_or_backward_pagination_stops() {
    for next_page in [None, Some(0), Some(1), Some(2), Some(3)] {
        assert_eq!(Metadata { total_count: 75, next_page }.after(2), next_page.filter(|&next| next == 3));
    }
}

#[test]
fn native_embed_links_prefer_a_valid_original_url() {
    let entry: Entry = serde_json::from_str(r#"{
        "id": 1, "type": "Embed", "source": {"url": "mailto:editor@example.test"},
        "embed": {"source_url": "https://example.test/video", "url": "https://example.test/embed"}
    }"#).unwrap();
    assert_eq!(entry.source_url().unwrap().as_str(), "https://example.test/video");
}
