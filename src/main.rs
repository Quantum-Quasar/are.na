mod arena;
mod media;

use arena::{Channel, Entry, Event, Request, Snapshot};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet},
    env,
    ops::Range,
    process::Command,
    rc::Rc,
    sync::{atomic::Ordering, mpsc},
};

slint::include_modules!();

const ROW_OVERSCAN: usize = 2;
type Blocks = Rc<VecModel<TileRow>>;

enum Message {
    Api(Event),
    Image(media::Finished),
}

struct State {
    api: arena::Client,
    media: media::Workers,
    generation: u64,
    image_epoch: u64,
    slug: String,
    channel: Option<Channel>,
    entries: Vec<Entry>,
    ids: HashSet<u64>,
    total: usize,
    next: Option<u32>,
    busy: bool,
    rows: Blocks,
    columns: usize,
    visible: Range<usize>,
    photos: HashMap<usize, Image>,
    failed: HashSet<usize>,
    preview: Option<usize>,
    selection: u64,
    preview_pending: bool,
    connected: Vec<Channel>,
    connection_page: Option<u32>,
    connections_busy: bool,
}

impl State {
    fn new(api: arena::Client, media: media::Workers, rows: Blocks) -> Self {
        Self {
            api, media, rows,
            generation: 0, image_epoch: 0, slug: String::new(), channel: None,
            entries: Vec::new(), ids: HashSet::new(), total: 0, next: None, busy: false,
            columns: 3, visible: 0..0, photos: HashMap::new(), failed: HashSet::new(),
            preview: None, selection: 0, preview_pending: false, connected: Vec::new(), connection_page: None, connections_busy: false,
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
            let rows = self.failed.drain().map(|index| index / self.columns).collect::<BTreeSet<_>>();
            for row in rows { self.redraw_row(row); }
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
        self.api.generation.store(self.generation, Ordering::Relaxed);
    }

    fn clear_entries(&mut self, ui: &AppWindow) {
        self.image_epoch += 1;
        self.entries.clear();
        self.ids.clear();
        self.total = 0;
        self.next = None;
        self.photos.clear();
        self.failed.clear();
        self.rows.clear();
        self.visible = 0..0;
        self.media.schedule(Vec::new());
        ui.invoke_reset_scroll();
    }

    fn set_snapshot(&mut self, ui: &AppWindow, snapshot: Snapshot) {
        self.slug.clone_from(&snapshot.channel.slug);
        ui.set_channel_title(snapshot.channel.title.as_str().into());
        ui.set_channel_slug(snapshot.channel.slug.as_str().into());
        ui.set_owner(snapshot.channel.owner.name.as_str().into());
        ui.set_description(snapshot.channel.description.as_ref().map_or("", |value| value.plain.as_str()).into());
        self.channel = Some(snapshot.channel);
        let same = self.total == snapshot.page.meta.total_count
            && self.entries.starts_with(&snapshot.page.data);
        if !same || self.entries.is_empty() {
            self.close(ui);
            self.clear_entries(ui);
            self.set_page(ui, snapshot.page);
        } else {
            self.status(ui);
        }
    }

    fn set_page(&mut self, ui: &AppWindow, page: arena::Page<Entry>) {
        let first = self.entries.len() / self.columns;
        self.total = page.meta.total_count;
        self.next = page.meta.next_page;
        self.entries.extend(page.data.into_iter().filter(|entry| self.ids.insert(entry.id)));
        let last = self.entries.len().div_ceil(self.columns);
        for row in first..last {
            let data = self.row(row);
            if row < self.rows.row_count() { self.rows.set_row_data(row, data); }
            else { self.rows.push(data); }
        }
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

    fn row(&self, row: usize) -> TileRow {
        let from = row * self.columns;
        let to = self.entries.len().min(from + self.columns);
        let tiles = (from..to).map(|index| {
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
        }).collect::<Vec<_>>();
        TileRow { tiles: model(tiles) }
    }

    fn redraw_row(&self, row: usize) {
        if row < self.rows.row_count() { self.rows.set_row_data(row, self.row(row)); }
    }

    fn viewport(&mut self, ui: &AppWindow) {
        let columns = ui.get_columns().clamp(2, 4) as usize;
        let moved_columns = self.columns != columns;
        self.columns = columns;
        let count = self.entries.len();
        let first = ui.get_first_row().max(0) as usize;
        let last = ui.get_last_row().max(1) as usize;
        let visible = (first.saturating_sub(ROW_OVERSCAN) * columns).min(count)..((last + ROW_OVERSCAN) * columns).min(count);
        if !moved_columns && visible == self.visible { return; }
        self.visible = visible;
        let mut changed = BTreeSet::new();
        self.photos.retain(|index, _| {
            let keep = self.visible.contains(index);
            if !keep { changed.insert(*index / columns); }
            keep
        });
        if moved_columns {
            self.rows.set_vec((0..count.div_ceil(columns)).map(|row| self.row(row)).collect::<Vec<_>>());
        } else {
            for row in changed { self.redraw_row(row); }
        }
        self.schedule();
    }

    fn schedule(&self) {
        let mut jobs = Vec::new();
        if let Some(index) = self.preview.filter(|_| self.preview_pending)
            && let Some(url) = self.entries[index].image_url(true) {
            jobs.push(media::Job { key: media::Key { epoch: self.image_epoch, index, preview: true }, url: url.into() });
        }
        for index in self.visible.clone() {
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
            is_channel: entry.kind == "Channel" && entry.slug.is_some(),
        });
        ui.set_previous_enabled(index > 0);
        ui.set_next_enabled(index + 1 < self.entries.len());
        self.preview = Some(index);
        self.connected.clear();
        self.connection_page = Some(1);
        self.connections_busy = false;
        ui.set_connections(ModelRc::default());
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
            self.preview_pending = false;
            ui.set_preview_open(false);
            ui.set_block(BlockView::default());
            self.schedule();
        }
    }

    fn fetch_connections(&mut self, ui: &AppWindow) {
        if self.connections_busy { return; }
        let Some((index, page)) = self.preview.zip(self.connection_page) else { return; };
        self.connections_busy = true;
        ui.set_connections_busy(true);
        ui.set_connections_status("".into());
        self.api.send(Request::Connections {
            generation: self.generation, selection: self.selection, id: self.entries[index].id, page,
        });
    }

    fn image(&mut self, ui: &AppWindow, result: media::Finished) {
        let key = result.key;
        if key.epoch != self.image_epoch { return; }
        if key.preview {
            if Some(key.index) != self.preview { return; }
            self.preview_pending = false;
            let mut view = ui.get_block();
            if let Some(pixels) = result.pixels { view.photo = Image::from_rgba8(pixels); }
            else if view.awaiting_image { view.image_failed = true; }
            view.awaiting_image = false;
            ui.set_block(view);
        } else if self.visible.contains(&key.index) {
            if let Some(pixels) = result.pixels { self.photos.insert(key.index, Image::from_rgba8(pixels)); }
            else { self.failed.insert(key.index); }
            self.redraw_row(key.index / self.columns);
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
                    Err(error) => {
                        let denied = matches!(error.code, Some(401 | 403 | 404));
                        if denied {
                            self.channel = None;
                            self.clear_entries(ui);
                            ui.set_channel_slug("".into());
                            ui.set_owner("".into());
                            ui.set_description("".into());
                        }
                        if self.channel.is_none() { ui.set_channel_title("Channels".into()); }
                        self.notice(ui, error.message, true);
                    }
                }
                self.status(ui);
                self.schedule();
            }
            Event::More(generation, result) if generation == self.generation => {
                self.busy = false;
                match result {
                    Ok(page) => self.set_page(ui, page),
                    Err(error) => self.notice(ui, error.message, true),
                }
                self.status(ui);
            }
            Event::Connections(generation, selection, result) if generation == self.generation
                && selection == self.selection && self.preview.is_some() => {
                self.connections_busy = false;
                ui.set_connections_busy(false);
                match result {
                    Ok(page) => {
                        self.connection_page = page.meta.next_page;
                        self.connected.extend(page.data);
                        ui.set_connections(model(self.connected.iter().map(|entry| ChannelLink {
                            slug: entry.slug.as_str().into(), title: entry.title.as_str().into(),
                        }).collect()));
                        ui.set_connections_started(true);
                        ui.set_connections_more(self.connection_page.is_some());
                        ui.set_connections_status(if self.connected.is_empty() { "No visible connections.".into() } else { "".into() });
                    }
                    Err(error) => ui.set_connections_status(error.message.into()),
                }
            }
            _ => {}
        }
    }
}

fn number(index: usize) -> SharedString { format!("{:03}", index + 1).into() }

fn excerpt(text: &str, chars: usize) -> &str {
    let text = text.trim();
    text.char_indices().nth(chars).map_or(text, |(end, _)| &text[..end])
}

fn model<T: Clone + 'static>(data: Vec<T>) -> ModelRc<T> { ModelRc::new(VecModel::from(data)) }

fn deliver(window: &slint::Weak<AppWindow>, tx: &mpsc::Sender<Message>, message: Message) {
    if tx.send(message).is_ok() { let _ = window.upgrade_in_event_loop(|ui| ui.invoke_drain()); }
}

fn open_web(ui: &AppWindow, state: &State, source: bool) {
    let address = if let Some(index) = state.preview {
        let entry = &state.entries[index];
        if source { entry.source_url().map(str::to_owned) } else { Some(entry.web_url()) }
    } else { state.channel.as_ref().map(|channel| arena::channel_url(&channel.slug)) };
    let Some(url) = address.as_deref().and_then(arena::web_url) else { return; };
    if Command::new("xdg-open").arg(url.as_str()).spawn().map(|mut child| std::thread::spawn(move || child.wait())).is_err() {
        if state.preview.is_some() { ui.set_connections_status("Couldn’t open the browser. Check that xdg-open is installed.".into()); }
        else { state.notice(ui, "Couldn’t open the browser. Check that xdg-open is installed.", true); }
    }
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
    ui.set_authenticated(token.is_some());
    ui.set_starter(model(arena::PICKS.iter().map(|(slug, title)| ChannelLink { slug: (*slug).into(), title: (*title).into() }).collect()));
    let rows = Rc::new(VecModel::default());
    ui.set_rows(ModelRc::from(rows.clone()));
    let (tx, rx) = mpsc::channel();
    let weak = ui.as_weak();
    let api_tx = tx.clone();
    let api = arena::Client::spawn(token, cache.clone(), move |event| deliver(&weak, &api_tx, Message::Api(event)));
    let weak = ui.as_weak();
    let media = media::Workers::spawn(cache, move |result| deliver(&weak, &tx, Message::Image(result)));
    let state = Rc::new(RefCell::new(State::new(api, media, rows)));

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
        for message in rx.try_iter() {
            match message {
                Message::Api(event) => s.receive(&ui, event),
                Message::Image(image) => s.image(&ui, image),
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_viewport_changed(move || { let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_sync_viewport()); });
    callback!(on_sync_viewport, |s, ui| s.viewport(&ui));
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
    callback!(on_open_web, |s, ui| open_web(&ui, s, false));
    callback!(on_open_source, |s, ui| open_web(&ui, s, true));
    callback!(on_enter_channel, |s, ui| {
        if let Some(slug) = s.preview.and_then(|index| s.entries[index].slug.clone()) { s.open(&ui, &slug, false); }
    });
    callback!(on_fetch_connections, |s, ui| s.fetch_connections(&ui));
    state.borrow_mut().open(&ui, arg.as_deref().unwrap_or(arena::PICKS[0].0), false);
    ui.run()
}
