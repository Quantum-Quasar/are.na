# Contact Sheet

A read-only Are.na browser for Linux. It draws its own window with Slint and FemtoVG (OpenGL) on Wayland. No webview. External links open in your default browser.

## Screenshots

![Contact Sheet browsing the Field notes channel](docs/contact-sheet-channel.png)

![A block preview with the full image, title, source, and connection controls](docs/contact-sheet-preview.png)

## Run

You need Rust, a Wayland session, working EGL/OpenGL drivers, and libxkbcommon. Install `xdg-utils` for opening links if `xdg-open` isn't already available. The Paper interface uses Noto Sans and Noto Serif when available; the other interfaces bundle their fonts.

```sh
cargo run --locked --release
cargo run --locked --release -- https://www.are.na/damon/worldmaking
```

Paste a channel URL, enter a slug, or pick one of the public channels in the sidebar. To view private channels your account has access to, launch with a read-only [personal access token](https://www.are.na/settings/personal-access-tokens) in `ARENA_ACCESS_TOKEN`. The app does not save the token or write channel or image caches in token sessions.

| Shortcut | Action |
|---|---|
| Ctrl+K | Focus and select the channel address |
| Ctrl+R | Refresh the current channel |
| Ctrl+, | Open or close settings |
| Ctrl+Enter | Preview the selected block |
| Arrow keys | Move through blocks while the grid is focused |
| Left / Right | Previous / next block in the preview |
| Esc | Close the preview or settings |

**Load more** fetches another page. Refreshing reloads from page one so stale later pages aren't mixed with new results. **Show connections** in a block preview opens a list of linked channels. Guest sessions cache up to 12 recent first pages (4 MiB of metadata total) and 192 thumbnails under `$XDG_CACHE_HOME/contact-sheet` (default `~/.cache/contact-sheet`). Cached pages can open before a refresh finishes; more pages and uncached images require the network.

## Change the look

Open **Settings** at the bottom of the sidebar. Changes apply immediately and are saved in `$XDG_CONFIG_HOME/contact-sheet/settings.json` (default `~/.config/contact-sheet/settings.json`).

- **Paper**: the default.
- **Paper dark**: the same layout on a dark ground.
- **Trail**: soft rounded tiles, with 187 palettes and eight fonts to choose from.
- **Chapters**: flat color bands, square corners, and heavy type. Each channel keeps its own color.

The palettes come from [Monkeytype](https://github.com/monkeytypegame/monkeytype); text colors are adjusted where needed to stay readable. The bundled fonts are under the [SIL Open Font License](ui/fonts/OFL.txt).

## Edit the UI

- `ui/app.slint`: window, channel rail, and virtualized grid.
- `ui/theme.slint`: the designs (colors, type, shapes) and shared controls.
- `ui/settings.slint`: settings pane.
- `src/theme.rs`: saved settings and Trail palettes.
- `ui/card.slint` and `ui/preview.slint`: grid tile and block preview.
- `src/arena.rs` and `src/media.rs`: API and background image loading.

`slint-viewer --style fluent --auto-reload ui/app.slint` previews the layout without the Rust backend. Run the app to review it with live channels.

## Package the executable

```sh
cargo build --locked --release
strip --strip-all -o target/contact-sheet target/release/contact-sheet
```

The second command writes a stripped copy and leaves Cargo's build output intact.

## Add to your application menu

Build the release executable as above, then install it with the desktop entry and icon. The `desktop-file-install` command is provided by `desktop-file-utils`.

```sh
app_data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 target/contact-sheet "$HOME/.local/bin/contact-sheet"
install -Dm644 packaging/contact-sheet.svg "$app_data/icons/hicolor/scalable/apps/contact-sheet.svg"
desktop-file-install --dir="$app_data/applications" \
  --set-key=Exec --set-value="\"$HOME/.local/bin/contact-sheet\"" \
  packaging/contact-sheet.desktop
```

Search for **are.na** in your application launcher. Repeat the binary install after rebuilding to update the launcher’s copy.

Run the cache, pagination, browser command, and image regressions with `cargo test --locked`.

If you redistribute the app, review [Slint's desktop license options](https://slint.dev/pricing).
