//! Saved appearance, and the Trail design's colors derived from a palette.
//! The other designs are written out in `ui/theme.slint`.

mod palettes;

use crate::{AppWindow, Colors, Design, PaletteChoice, PaletteFilter, Settings, Theme, arena, model};
use palettes::PALETTES;
use serde::{Deserialize, Serialize};
use slint::{Color, ComponentHandle, ModelRc, VecModel};
use std::{cell::RefCell, env, io::{self, Read, Write}, path::{Path, PathBuf}, rc::Rc};

/// Bundled in `ui/fonts`; names must match the font files.
const FONTS: [&str; 8] = [
    "Lexend Deca", "Geist", "Space Grotesk", "Montserrat",
    "Nunito", "Atkinson Hyperlegible Next", "JetBrains Mono", "Roboto Mono",
];
const CHAPTERS: u32 = 5;
const FILE_LIMIT: u64 = 4096;
/// WCAG AA for body text.
const READABLE: f32 = 4.5;

pub struct Palette {
    id: &'static str,
    popular: bool,
    colors: [u32; 6],
}

impl Palette {
    fn find(id: &str) -> Option<&'static Self> { PALETTES.iter().find(|palette| palette.id == id) }

    fn name(&self) -> String {
        self.id.split('_').map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        }).collect::<Vec<_>>().join(" ")
    }

    fn dark(&self) -> bool {
        Rgb::new(self.colors[0]).text_goal() == Rgb::WHITE
    }

    fn matches(&self, filter: PaletteFilter, query: &str) -> bool {
        // Searching looks through everything unless a light or dark tab narrows it.
        (match filter {
            PaletteFilter::Popular => self.popular || !query.is_empty(),
            PaletteFilter::Dark => self.dark(),
            PaletteFilter::Light => !self.dark(),
            PaletteFilter::All => true,
        }) && self.name().to_lowercase().contains(query)
    }

    fn choice(&self) -> PaletteChoice {
        let [ground, _, muted, ink, accent, _] = self.colors.map(|color| Rgb::new(color).into());
        PaletteChoice { id: self.id.into(), name: self.name().into(), ground, muted, accent, ink }
    }

    /// Palettes were made for a typing test, so text colors are nudged until they can be read here.
    fn colors(&self) -> Colors {
        let [ground, soft, sub, text, main, warn] = self.colors.map(Rgb::new);
        let [soft, selected, channel, faint, alert] = [
            soft, main.over(ground, 0.14), main.over(ground, 0.22), sub.over(soft, 0.16), warn.over(ground, 0.16),
        ].map(|fill| fill.toward_readable(ground));
        let ink = text.readable_on(&[ground, soft, faint, selected, channel, alert]);
        let muted = sub.readable_on(&[ground, soft]);
        let accent_ink = main.readable_on(&[ground, soft, faint, selected, channel]);
        let on_accent = [ground, ink, Rgb::BLACK, Rgb::WHITE].into_iter()
            .find(|color| color.contrast(main) >= READABLE).unwrap_or(Rgb::BLACK);
        let line = sub.over(ground, 0.3);
        // Moving away from the label color keeps hovered buttons readable.
        let away = if on_accent.luminance() < main.luminance() { Rgb::WHITE } else { Rgb::BLACK };
        Colors {
            dark: self.dark(),
            ground: ground.into(), panel: soft.into(), surface: ground.into(), line: line.into(),
            ink: ink.into(), muted: muted.into(), faint: faint.into(), soft: soft.into(),
            accent: main.into(), on_accent: on_accent.into(),
            accent_hover: away.over(main, 0.15).into(), accent_press: away.over(main, 0.3).into(),
            accent_ink: accent_ink.into(), focus: accent_ink.into(), selected: selected.into(),
            text_tile: soft.into(), channel_tile: channel.into(),
            alert: alert.into(), error: warn.readable_on(&[ground, alert]).into(),
            field: soft.into(), field_muted: muted.into(),
            rail: ground.into(), rail_ink: ink.into(), rail_muted: muted.into(), rail_line: line.into(),
            rail_hover: soft.into(), rail_selected: main.into(), rail_selected_ink: on_accent.into(),
            rail_accent: accent_ink.into(),
            lip: sub.over(ground, 0.45).into(), scrim: Color::from_argb_u8(200, 0, 0, 0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rgb([f32; 3]);

impl Rgb {
    const BLACK: Self = Self([0.; 3]);
    const WHITE: Self = Self([255.; 3]);

    fn new(hex: u32) -> Self { Self([16, 8, 0].map(|shift| f32::from((hex >> shift) as u8))) }

    fn over(self, base: Self, amount: f32) -> Self {
        Self(std::array::from_fn(|i| (self.0[i] * amount + base.0[i] * (1. - amount)).round()))
    }

    fn luminance(self) -> f32 {
        let [r, g, b] = self.0.map(|channel| {
            let value = channel / 255.;
            if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn text_goal(self) -> Self {
        if self.contrast(Self::WHITE) > self.contrast(Self::BLACK) { Self::WHITE } else { Self::BLACK }
    }

    /// Fades a fill into the ground until the ground's text color can be read on it too.
    fn toward_readable(self, ground: Self) -> Self {
        let goal = ground.text_goal();
        (0..=20).map(|step| ground.over(self, step as f32 / 20.))
            .find(|fill| goal.contrast(*fill) >= READABLE).unwrap_or(ground)
    }

    fn worst(self, grounds: &[Self]) -> f32 {
        grounds.iter().map(|ground| self.contrast(*ground)).fold(f32::INFINITY, f32::min)
    }

    fn readable_on(self, grounds: &[Self]) -> Self {
        let goal = if Self::WHITE.worst(grounds) > Self::BLACK.worst(grounds) { Self::WHITE } else { Self::BLACK };
        (0..=20).map(|step| goal.over(self, step as f32 / 20.))
            .find(|color| color.worst(grounds) >= READABLE).unwrap_or(goal)
    }
}

impl From<Rgb> for Color {
    fn from(Rgb([r, g, b]): Rgb) -> Self { Self::from_rgb_u8(r as u8, g as u8, b as u8) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Interface { #[default] Paper, PaperDark, Trail, Chapters }

impl From<Interface> for Design {
    fn from(value: Interface) -> Self {
        match value {
            Interface::Paper => Self::Paper,
            Interface::PaperDark => Self::PaperDark,
            Interface::Trail => Self::Trail,
            Interface::Chapters => Self::Chapters,
        }
    }
}

impl From<Design> for Interface {
    fn from(value: Design) -> Self {
        match value {
            Design::Paper => Self::Paper,
            Design::PaperDark => Self::PaperDark,
            Design::Trail => Self::Trail,
            Design::Chapters => Self::Chapters,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    interface: Interface,
    palette: String,
    font: String,
}

impl Default for Saved {
    fn default() -> Self { Self { interface: Interface::Paper, palette: "alduin".into(), font: FONTS[0].into() } }
}

impl Saved {
    fn load(path: &Path) -> Self {
        let read = || -> Option<Self> {
            let mut text = String::new();
            std::fs::File::open(path).ok()?.take(FILE_LIMIT).read_to_string(&mut text).ok()?;
            serde_json::from_str(&text).ok()
        };
        let mut saved = read().unwrap_or_default();
        if Palette::find(&saved.palette).is_none() { saved.palette = Self::default().palette; }
        if !FONTS.contains(&saved.font.as_str()) { saved.font = Self::default().font; }
        saved
    }

    fn store(&self, path: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        arena::atomic_write(path, |file| writeln!(file, "{text}"))
    }

    fn apply(&self, ui: &AppWindow) {
        let (theme, settings) = (ui.global::<Theme>(), ui.global::<Settings>());
        if let Some(palette) = Palette::find(&self.palette) {
            theme.set_trail(palette.colors());
            settings.set_palette(palette.id.into());
            settings.set_palette_name(palette.name().into());
        }
        theme.set_trail_font(self.font.as_str().into());
        theme.set_design(self.interface.into());
    }
}

fn settings_path() -> Option<PathBuf> {
    let absolute = |key| env::var_os(key).map(PathBuf::from).filter(|path| path.is_absolute());
    let root = absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))?;
    Some(root.join("contact-sheet/settings.json"))
}

/// A channel keeps the same color every time it is opened.
pub fn chapter(slug: &str) -> i32 {
    (slug.bytes().fold(0u32, |hash, byte| hash.wrapping_mul(33).wrapping_add(byte.into())) % CHAPTERS) as i32
}

/// Applies the saved appearance before the first frame and wires up the settings pane.
pub fn connect(ui: &AppWindow) {
    let path = settings_path();
    let saved = path.as_deref().map(Saved::load).unwrap_or_default();
    saved.apply(ui);
    let saved = Rc::new(RefCell::new(saved));
    let settings = ui.global::<Settings>();
    settings.set_fonts(model(FONTS.iter().map(|font| (*font).into()).collect()));
    let palettes = Rc::new(VecModel::default());
    settings.set_palettes(ModelRc::from(palettes.clone()));

    let weak = ui.as_weak();
    let search = move || {
        let Some(ui) = weak.upgrade() else { return; };
        let settings = ui.global::<Settings>();
        let query = settings.get_query().trim().to_lowercase();
        let filter = settings.get_filter();
        palettes.set_vec(PALETTES.iter().filter(|palette| palette.matches(filter, &query)).map(Palette::choice).collect::<Vec<_>>());
    };
    settings.on_search(search.clone());
    let weak = ui.as_weak();
    settings.on_begin(move || {
        if let Some(ui) = weak.upgrade() { ui.global::<Settings>().set_query("".into()); }
        search();
    });

    let weak = ui.as_weak();
    let change = Rc::new(move |edit: &dyn Fn(&mut Saved)| {
        let Some(ui) = weak.upgrade() else { return; };
        let mut saved = saved.borrow_mut();
        edit(&mut saved);
        saved.apply(&ui);
        let stored = path.as_deref().is_some_and(|path| saved.store(path).is_ok());
        ui.global::<Settings>().set_notice(if stored { "" } else { "Couldn’t save this choice. It lasts until you close the app." }.into());
    });
    let edit = change.clone();
    settings.on_choose_design(move |design| edit(&|saved| saved.interface = design.into()));
    let edit = change.clone();
    settings.on_choose_palette(move |id| edit(&|saved| saved.palette = id.as_str().into()));
    settings.on_choose_font(move |font| change(&|saved| saved.font = font.as_str().into()));
}

#[cfg(test)]
mod tests;
