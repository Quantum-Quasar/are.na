mod arena;
mod media;
mod theme;

use arena::{Channel, Entry, Event, Request, Snapshot};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    env,
    ops::Range,
    process::Command,
    rc::Rc,
    sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc},
};

slint::include_modules!();

const ROW_OVERSCAN: usize = 2;
type Blocks = Rc<VecModel<TileRow>>;

enum Message {
    Api(Event),
    Image(media::Finished),
    WebFailed { generation: u64, selection: Option<u64> },
}

struct State {
    api: arena::Client,
    media: media::Workers,
    generation: u64,
    image_epoch: u64,
    slug: String,
    channel: Option<Channel>,
    entries: Vec<Entry>,
    ids: HashSet<(bool, u64)>,
    total: usize,
    next: Option<u32>,
    busy: bool,
    rows: Blocks,
    columns: usize,
    visible: Range<usize>,
    prefetched: Range<usize>,
    photos: HashMap<usize, Image>,
    failed: HashSet<usize>,
    preview: Option<usize>,
    selection: u64,
    preview_pending: bool,
    connected: Rc<VecModel<ChannelLink>>,
    connection_slugs: HashSet<String>,
    connection_page: Option<u32>,
    connections_busy: bool,
}

impl State {
    fn new(api: arena::Client, media: media::Workers, rows: Blocks, connected: Rc<VecModel<ChannelLink>>) -> Self {
        Self {
            api, media, rows,
            generation: 0, image_epoch: 0, slug: String::new(), channel: None,
            entries: Vec::new(), ids: HashSet::new(), total: 0, next: None, busy: false,
            columns: 3, visible: 0..0, prefetched: 0..0, photos: HashMap::new(), failed: HashSet::new(),
            preview: None, selection: 0, preview_pending: false, connected,
            connection_slugs: HashSet::new(), connection_page: None, connections_busy: false,
        }
    }

    fn open(&mut self, ui: &AppWindow, input: &str, force: bool) {
        let Some(slug) = arena::channel_slug(input) else {
            self.notice(ui, "Paste an Are.na channel URL or enter its slug.", true);
            return;
        };
        if !force && self.busy && slug == self.slug { return; }
        self.advance_generation();
        self.close(ui);
        if self.channel.as_ref().is_none_or(|channel| channel.slug != slug) {
            self.channel = None;
            self.clear_entries(ui);
            ui.set_channel_title("Opening channel".into());
            ui.set_channel_slug("".into());
            ui.set_owner("".into());
            ui.set_description("".into());
        }
        if force {
            let failed = std::mem::take(&mut self.failed);
            for index in failed { self.update_tile_image(index); }
        }
        self.slug = slug.clone();
        ui.set_address(slug.clone().into());
        self.notice(ui, "", false);
        self.busy = true;
        self.status(ui);
        self.api.send(Request::Open { generation: self.generation, slug, force });
    }

    fn advance_generation(&mut self) {
        self.generation += 1;
        self.api.set_generation(self.generation);
    }

    fn clear_entries(&mut self, ui: &AppWindow) {
        self.close(ui);
        self.image_epoch += 1;
        self.entries.clear();
        self.ids.clear();
        self.total = 0;
        self.next = None;
        self.photos.clear();
        self.failed.clear();
        self.rows.clear();
        self.visible = 0..0;
        self.prefetched = 0..0;
        self.media.schedule(Vec::new());
        ui.invoke_reset_scroll();
    }

    fn report_page_error(&mut self, ui: &AppWindow, error: arena::Failure) {
        if error.unavailable() {
            self.channel = None;
            self.clear_entries(ui);
            ui.set_channel_slug("".into());
            ui.set_owner("".into());
            ui.set_description("".into());
        }
        if self.channel.is_none() { ui.set_channel_title("Channels".into()); }
        self.notice(ui, error.message, true);
    }

    fn set_snapshot(&mut self, ui: &AppWindow, snapshot: Snapshot) {
        self.slug.clone_from(&snapshot.channel.slug);
        ui.set_channel_title(snapshot.channel.title.as_str().into());
        ui.set_channel_slug(snapshot.channel.slug.as_str().into());
        ui.global::<Theme>().set_chapter(theme::chapter(&snapshot.channel.slug));
        ui.set_owner(snapshot.channel.owner.name.as_str().into());
        ui.set_description(snapshot.channel.description.as_ref().map_or("", |value| value.plain.as_str()).into());
        self.channel = Some(snapshot.channel);
        let same = self.total == snapshot.page.meta.total_count
            && self.entries == snapshot.page.data
            && self.next == snapshot.page.meta.after(1);
        if !same || self.entries.is_empty() {
            self.clear_entries(ui);
            self.set_page(ui, 1, snapshot.page);
        } else {
            self.status(ui);
        }
    }

    fn set_page(&mut self, ui: &AppWindow, requested: u32, page: arena::Page<Entry>) {
        let old_count = self.entries.len();
        self.total = page.meta.total_count;
        self.next = page.meta.after(requested);
        append_unique(&mut self.entries, &mut self.ids, page.data);
        let first = old_count.div_ceil(self.columns);
        if let Some(row) = self.rows.row_data(old_count / self.columns) {
            let end = self.entries.len().min(first * self.columns);
            for index in old_count..end {
                row.tiles.push_row(self.tile(index)).expect("rows are backed by VecModel");
            }
        }
        let last = self.entries.len().div_ceil(self.columns);
        self.rows.extend((first..last).map(|row| self.row(row)));
        self.status(ui);
        self.viewport(ui);
    }

    fn status(&self, ui: &AppWindow) {
        ui.set_busy(self.busy);
        ui.set_populated(!self.entries.is_empty());
        ui.set_item_count(self.entries.len().try_into().unwrap_or(i32::MAX));
        ui.set_has_more(self.next.is_some());
        ui.set_progress_text(match &self.channel {
            Some(_) if self.entries.len() < self.total => format!("{} / {} BLOCKS", self.entries.len(), self.total).into(),
            Some(_) => format!("{} {}", self.entries.len(), if self.entries.len() == 1 { "BLOCK" } else { "BLOCKS" }).into(),
            None if self.busy => "CONNECTING TO ARE.NA".into(),
            None => "CHANNEL BROWSER".into(),
        });
    }

    fn notice(&self, ui: &AppWindow, text: &str, error: bool) {
        ui.set_notice_error(error);
        ui.set_notice(text.into());
    }

    fn tile(&self, index: usize) -> Tile {
        let entry = &self.entries[index];
        Tile {
            index: index as i32,
            number: number(index),
            title: entry.title().into(),
            kind: entry.kind.as_str().into(),
            excerpt: excerpt(entry.text(), 140).into(),
            has_image: entry.image_url(false).is_some(),
            image_failed: self.failed.contains(&index),
            photo: self.photos.get(&index).cloned().unwrap_or_default(),
        }
    }

    fn row(&self, row: usize) -> TileRow {
        let start = row * self.columns;
        let end = self.entries.len().min(start + self.columns);
        TileRow { tiles: model((start..end).map(|index| self.tile(index)).collect()) }
    }

    fn update_tile_image(&self, index: usize) {
        if let Some(row) = self.rows.row_data(index / self.columns)
            && let Some(mut tile) = row.tiles.row_data(index % self.columns) {
            tile.photo = self.photos.get(&index).cloned().unwrap_or_default();
            tile.image_failed = self.failed.contains(&index);
            row.tiles.set_row_data(index % self.columns, tile);
        }
    }

    fn viewport(&mut self, ui: &AppWindow) {
        let columns = ui.get_columns().clamp(2, 4) as usize;
        let moved_columns = self.columns != columns;
        self.columns = columns;
        let count = self.entries.len();
        let first = ui.get_first_row().max(0) as usize;
        let last = ui.get_last_row().max(1) as usize;
        let visible = (first * columns).min(count)..(last * columns).min(count);
        let prefetched = (first.saturating_sub(ROW_OVERSCAN) * columns).min(count)
            ..((last + ROW_OVERSCAN) * columns).min(count);
        if !moved_columns && visible == self.visible && prefetched == self.prefetched { return; }
        self.visible = visible;
        let evict_low = self.prefetched.start..self.prefetched.end.min(prefetched.start);
        let evict_high = self.prefetched.start.max(prefetched.end)..self.prefetched.end;
        self.prefetched = prefetched;
        for index in evict_low.chain(evict_high) {
            if self.photos.remove(&index).is_some() && !moved_columns { self.update_tile_image(index); }
        }
        if moved_columns {
            self.rows.set_vec((0..count.div_ceil(columns)).map(|row| self.row(row)).collect::<Vec<_>>());
        }
        self.schedule();
    }

    fn schedule(&self) {
        let mut jobs = Vec::new();
        if let Some(index) = self.preview.filter(|_| self.preview_pending)
            && let Some(url) = self.entries.get(index).and_then(|entry| entry.image_url(true)) {
            jobs.push(media::Job { key: media::Key { epoch: self.image_epoch, index, preview: true }, url: url.into() });
        }
        for index in self.visible.clone()
            .chain(self.prefetched.start..self.visible.start)
            .chain(self.visible.end..self.prefetched.end) {
            if !self.photos.contains_key(&index) && !self.failed.contains(&index)
                && let Some(url) = self.entries[index].image_url(false) {
                jobs.push(media::Job { key: media::Key { epoch: self.image_epoch, index, preview: false }, url: url.into() });
            }
        }
        self.media.schedule(jobs);
    }

    fn more(&mut self, ui: &AppWindow) {
        if self.busy { return; }
        let Some(page) = self.next else { return; };
        self.notice(ui, "", false);
        self.busy = true;
        self.status(ui);
        self.api.send(Request::More { generation: self.generation, slug: self.slug.clone(), page });
    }

    fn show(&mut self, ui: &AppWindow, index: usize) {
        let Some(entry) = self.entries.get(index) else { return; };
        if self.preview == Some(index) { return; }
        self.selection += 1;
        self.api.set_selection(self.selection);
        let has_image = entry.image_url(true).is_some();
        self.preview_pending = has_image;
        let photo = self.photos.get(&index).cloned();
        ui.set_block(BlockView {
            number: number(index), title: entry.title().into(), kind: entry.kind.to_uppercase().into(),
            text: entry.text().into(),
            image_label: entry.image.as_ref().and_then(|image| image.alt_text.as_deref()).unwrap_or_else(|| entry.title()).into(),
            has_image, awaiting_image: has_image && photo.is_none(), image_failed: false,
            photo: photo.unwrap_or_default(),
            has_source: entry.source_url().is_some(),
            is_channel: entry.is_channel() && entry.slug.is_some(),
        });
        self.preview = Some(index);
        self.connected.clear();
        self.connection_slugs.clear();
        self.connection_page = Some(1);
        self.connections_busy = false;
        ui.set_preview_notice("".into());
        ui.set_connections_status("".into());
        ui.set_connections_more(false);
        ui.set_connections_busy(false);
        ui.set_connections_started(false);
        ui.set_active_index(index as i32);
        ui.set_preview_open(true);
        self.schedule();
    }

    fn close(&mut self, ui: &AppWindow) {
        if self.preview.take().is_some() {
            self.selection += 1;
            self.api.set_selection(self.selection);
            self.connected.clear();
            self.connection_slugs.clear();
            self.preview_pending = false;
            ui.set_preview_open(false);
            ui.set_block(BlockView::default());
            self.schedule();
        }
    }

    fn fetch_connections(&mut self, ui: &AppWindow) {
        if self.connections_busy { return; }
        let Some((index, page)) = self.preview.zip(self.connection_page) else { return; };
        let Some(entry) = self.entries.get(index) else { return; };
        self.connections_busy = true;
        ui.set_connections_busy(true);
        ui.set_connections_status("".into());
        self.api.send(Request::Connections {
            generation: self.generation, selection: self.selection, id: entry.id, page,
        });
    }

    fn image(&mut self, ui: &AppWindow, result: media::Finished) {
        let key = result.key;
        self.media.acknowledge(key);
        if key.epoch != self.image_epoch { return; }
        if matches!(result.outcome, media::Outcome::Obsolete) {
            self.schedule();
            return;
        }
        if key.preview {
            if Some(key.index) != self.preview { return; }
            self.preview_pending = false;
            let mut view = ui.get_block();
            if let media::Outcome::Ready(pixels) = result.outcome { view.photo = pixels.into_image(); }
            else if view.awaiting_image { view.image_failed = true; }
            view.awaiting_image = false;
            ui.set_block(view);
        } else if self.prefetched.contains(&key.index) {
            if let media::Outcome::Ready(pixels) = result.outcome { self.photos.insert(key.index, pixels.into_image()); }
            else { self.failed.insert(key.index); }
            self.update_tile_image(key.index);
        }
    }

    fn receive(&mut self, ui: &AppWindow, event: Event) {
        match event {
            Event::Library(entries) => ui.set_recent(model(entries.into_iter().filter(|entry| !arena::PICKS.iter().any(|(slug, _)| *slug == entry.slug)).map(|entry| ChannelLink {
                slug: entry.slug.into(), title: entry.title.into(),
            }).collect())),
            Event::Cached(generation, snapshot) if generation == self.generation => {
                self.notice(ui, "", false);
                self.set_snapshot(ui, snapshot);
            }
            Event::Opened(generation, result) if generation == self.generation => {
                self.busy = false;
                match result {
                    Ok(snapshot) => {
                        self.notice(ui, "", false);
                        self.set_snapshot(ui, snapshot);
                    }
                    Err(error) => self.report_page_error(ui, error),
                }
                self.status(ui);
                self.schedule();
            }
            Event::More(generation, requested, result) if generation == self.generation => {
                self.busy = false;
                match result {
                    Ok(page) if page.meta.total_count != self.total => {
                        let slug = self.slug.clone();
                        self.open(ui, &slug, true);
                        self.notice(ui, "This channel changed. Reloading from the first page…", false);
                    }
                    Ok(page) => self.set_page(ui, requested, page),
                    Err(error) => self.report_page_error(ui, error),
                }
                self.status(ui);
            }
            Event::Connections(generation, selection, requested, result) if generation == self.generation
                && selection == self.selection && self.preview.is_some() => {
                self.connections_busy = false;
                ui.set_connections_busy(false);
                match result {
                    Ok(page) => {
                        self.connection_page = page.meta.after(requested);
                        self.connected.extend(page.data.into_iter().filter(|entry| self.connection_slugs.insert(entry.slug.clone()))
                            .map(|entry| ChannelLink { slug: entry.slug.into(), title: entry.title.into() }));
                        ui.set_connections_started(true);
                        ui.set_connections_more(self.connection_page.is_some());
                        ui.set_connections_status(if self.connected.row_count() == 0 { "No visible connections.".into() } else { "".into() });
                    }
                    Err(error) => ui.set_connections_status(error.message.into()),
                }
            }
            _ => {}
        }
    }
}

fn append_unique(entries: &mut Vec<Entry>, seen: &mut HashSet<(bool, u64)>, page: Vec<Entry>) {
    entries.extend(page.into_iter().filter(|entry| seen.insert(entry.key())));
}

fn number(index: usize) -> SharedString { format!("{:03}", index + 1).into() }

fn excerpt(text: &str, chars: usize) -> &str {
    let text = text.trim();
    text.char_indices().nth(chars).map_or(text, |(end, _)| &text[..end])
}

fn model<T: Clone + 'static>(data: Vec<T>) -> ModelRc<T> { ModelRc::new(VecModel::from(data)) }

#[derive(Clone)]
struct Sender {
    window: slint::Weak<AppWindow>,
    tx: mpsc::Sender<Message>,
    queued: Arc<AtomicBool>,
}

impl Sender {
    fn send(&self, message: Message) {
        if self.tx.send(message).is_ok() && !self.queued.swap(true, Ordering::AcqRel) {
            let _ = self.window.upgrade_in_event_loop(|ui| ui.invoke_drain());
        }
    }
}

fn browser_command(program: impl AsRef<std::ffi::OsStr>, url: &url::Url) -> Command {
    let mut command = Command::new(program);
    command.arg(url.as_str()).env_remove("ARENA_ACCESS_TOKEN");
    command
}

fn open_web(state: &State, source: bool, sender: &Sender) {
    let selection = state.preview.map(|_| state.selection);
    let address = if let Some(index) = state.preview {
        let Some(entry) = state.entries.get(index) else { return; };
        if source { entry.source_url() } else { arena::web_url(&entry.web_url()) }
    } else {
        state.channel.as_ref().and_then(|channel| arena::web_url(&arena::channel_url(&channel.slug)))
    };
    let Some(url) = address else { return; };
    let generation = state.generation;
    let sender = sender.clone();
    std::thread::spawn(move || {
        if !browser_command("xdg-open", &url).status().is_ok_and(|status| status.success()) {
            sender.send(Message::WebFailed { generation, selection });
        }
    });
}

fn main() -> Result<(), slint::PlatformError> {
    let mut args = env::args().skip(1);
    let arg = args.next();
    if matches!(arg.as_deref(), Some("--help" | "-h")) {
        println!("Contact Sheet — native Are.na browser\n\nUsage: contact-sheet [CHANNEL_SLUG_OR_URL]\nSet ARENA_ACCESS_TOKEN for a private-channel session.");
        return Ok(());
    }
    let token = env::var("ARENA_ACCESS_TOKEN").ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let cache = if token.is_none() { arena::cache_dir() } else { None };
    let ui = AppWindow::new()?;
    theme::connect(&ui);
    ui.set_authenticated(token.is_some());
    ui.set_starter(model(arena::PICKS.iter().map(|(slug, title)| ChannelLink { slug: (*slug).into(), title: (*title).into() }).collect()));
    let rows = Rc::new(VecModel::default());
    ui.set_rows(ModelRc::from(rows.clone()));
    let connected = Rc::new(VecModel::default());
    ui.set_connections(ModelRc::from(connected.clone()));
    let (tx, rx) = mpsc::channel();
    let queued = Arc::new(AtomicBool::new(false));
    let sender = Sender { window: ui.as_weak(), tx, queued: queued.clone() };
    let api_sender = sender.clone();
    let api = arena::Client::spawn(token, cache.clone(), move |event| api_sender.send(Message::Api(event)));
    let media_sender = sender.clone();
    let media = media::Workers::spawn(cache, move |result| media_sender.send(Message::Image(result)));
    let state = Rc::new(RefCell::new(State::new(api, media, rows, connected)));

    macro_rules! callback {
        ($name:ident, |$state:ident, $ui:ident $(, $arg:ident)*| $body:expr) => {{
            let state = state.clone();
            let weak = ui.as_weak();
            ui.$name(move |$($arg),*| {
                if let Some($ui) = weak.upgrade() {
                    let $state = &mut *state.borrow_mut();
                    $body
                }
            });
        }};
    }
    callback!(on_drain, |s, ui| {
        queued.store(false, Ordering::Release);
        for message in rx.try_iter() {
            match message {
                Message::Api(event) => s.receive(&ui, event),
                Message::Image(image) => s.image(&ui, image),
                Message::WebFailed { generation, selection } if generation == s.generation
                    && selection == s.preview.map(|_| s.selection) => {
                    let message = "Couldn’t open the link. Check your default browser and xdg-open.";
                    if selection.is_some() { ui.set_preview_notice(message.into()); }
                    else { s.notice(&ui, message, true); }
                }
                Message::WebFailed { .. } => {}
            }
        }
    });
    let weak = ui.as_weak();
    let viewport_queued = Rc::new(Cell::new(false));
    let pending = viewport_queued.clone();
    ui.on_viewport_changed(move || {
        if !pending.replace(true) { let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_sync_viewport()); }
    });
    callback!(on_sync_viewport, |s, ui| {
        viewport_queued.set(false);
        s.viewport(&ui);
    });
    callback!(on_open_channel, |s, ui, input| { s.open(&ui, input.as_str(), false); });
    callback!(on_refresh, |s, ui| {
        if !s.busy && !s.slug.is_empty() { let slug = s.slug.clone(); s.open(&ui, &slug, true); }
    });
    callback!(on_load_more, |s, ui| s.more(&ui));
    callback!(on_show_block, |s, ui, index| if let Ok(index) = usize::try_from(index) { s.show(&ui, index); });
    callback!(on_close_block, |s, ui| s.close(&ui));
    callback!(on_step_block, |s, ui, direction| {
        if let Some(index) = s.preview.and_then(|index| index.checked_add_signed(direction as isize)) { s.show(&ui, index); }
    });
    let link_sender = sender.clone();
    callback!(on_open_web, |s, _ui| open_web(s, false, &link_sender));
    callback!(on_open_source, |s, _ui| open_web(s, true, &sender));
    callback!(on_enter_channel, |s, ui| {
        if let Some(slug) = s.preview.and_then(|index| s.entries.get(index)).and_then(|entry| entry.slug.clone()) {
            s.open(&ui, &slug, false);
        }
    });
    callback!(on_fetch_connections, |s, ui| s.fetch_connections(&ui));
    state.borrow_mut().open(&ui, arg.as_deref().unwrap_or(arena::PICKS[0].0), false);
    ui.run()
}

#[cfg(test)]
mod tests;
