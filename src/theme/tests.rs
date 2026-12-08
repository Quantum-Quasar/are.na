use super::*;

fn rgb(color: Color) -> Rgb { Rgb([color.red(), color.green(), color.blue()].map(f32::from)) }

#[test]
fn every_palette_keeps_text_readable() {
    assert_eq!(PALETTES.len(), 187);
    assert_eq!(PALETTES.iter().filter(|palette| palette.popular).count(), 12);
    let mut bad = Vec::new();
    for palette in PALETTES {
        let c = palette.colors();
        for (what, text, ground) in [
            ("ink", c.ink, c.ground), ("ink on band", c.ink, c.field), ("ink on hover", c.ink, c.faint),
            ("ink on channel", c.ink, c.channel_tile), ("muted", c.muted, c.ground), ("muted on band", c.field_muted, c.field),
            ("accent", c.accent_ink, c.ground), ("notice", c.accent_ink, c.selected),
            ("button", c.on_accent, c.accent), ("hovered button", c.on_accent, c.accent_hover),
            ("error", c.error, c.ground), ("error notice", c.error, c.alert),
        ] {
            let contrast = rgb(text).contrast(rgb(ground));
            if contrast < READABLE { bad.push(format!("{} {what} {contrast:.2}", palette.id)); }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn search_reaches_past_the_popular_tab() {
    let count = |filter, query: &str| PALETTES.iter().filter(|palette| palette.matches(filter, query)).count();
    assert_eq!(count(PaletteFilter::Popular, ""), 12);
    assert_eq!(count(PaletteFilter::All, ""), 187);
    assert_eq!(count(PaletteFilter::Dark, "") + count(PaletteFilter::Light, ""), 187);
    assert!(count(PaletteFilter::Popular, "rose pine") > 0);
}

#[test]
fn settings_survive_a_restart_and_ignore_bad_values() {
    let dir = env::temp_dir().join(format!("contact-sheet-settings-{}", std::process::id()));
    let path = dir.join("settings.json");
    assert_eq!(Saved::load(&path), Saved::default());
    let saved = Saved { interface: Interface::PaperDark, palette: "nord".into(), font: "Geist".into() };
    saved.store(&path).unwrap();
    assert_eq!(Saved::load(&path), saved);
    std::fs::write(&path, r#"{"interface":"trail","palette":"gone","font":"gone"}"#).unwrap();
    assert_eq!(Saved::load(&path), Saved { interface: Interface::Trail, ..Saved::default() });
    std::fs::write(&path, "{").unwrap();
    assert_eq!(Saved::load(&path), Saved::default());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn suggested_channels_have_different_chapter_colors() {
    let colors: std::collections::HashSet<_> = arena::PICKS.iter().map(|(slug, _)| chapter(slug)).collect();
    assert_eq!(colors.len(), arena::PICKS.len());
}
