# Contact Sheet

A read-only Are.na browser for Linux. It draws its own window with Slint and FemtoVG (OpenGL) on Wayland. No webview. External links open in your default browser.

## Screenshots

![Contact Sheet browsing the Field notes channel](docs/contact-sheet-channel.png)

![A block preview with the full image, title, source, and connection controls](docs/contact-sheet-preview.png)

## Run

You need Rust, a Wayland session, working EGL/OpenGL drivers, and libxkbcommon. Install `xdg-utils` for opening links if `xdg-open` isn't already available. The interface uses Noto Sans and Noto Serif when available.

```sh
cargo run --locked --release
cargo run --locked --release -- https://www.are.na/damon/worldmaking
```

Paste a channel URL, enter a slug, or pick one of the public channels in the sidebar. To view private channels your account has access to, launch with a read-only [personal access token](https://www.are.na/settings/personal-access-tokens) in `ARENA_ACCESS_TOKEN`. The app does not save the token or write channel or image caches in token sessions.

| Shortcut | Action |
|---|---|
| Ctrl+K | Focus and select the channel address |
| Ctrl+R | Refresh the current channel |
| Ctrl+Enter | Preview the selected block |
| Arrow keys | Move through blocks while the grid is focused |
| Left / Right | Previous / next block in the preview |
| Esc | Close the preview |

**Load more** fetches another page. Refreshing reloads from page one so stale later pages aren't mixed with new results. **Show connections** in a block preview opens a list of linked channels. Guest sessions cache up to 12 recent first pages (4 MiB of metadata total) and 192 thumbnails under `$XDG_CACHE_HOME/contact-sheet` (default `~/.cache/contact-sheet`). Cached pages can open before a refresh finishes; more pages and uncached images require the network.

## Edit the UI

- `ui/app.slint`: window, channel rail, and virtualized grid.
- `ui/theme.slint`: palette, type, and shared controls.
- `ui/card.slint` and `ui/preview.slint`: grid tile and block preview.
- `src/arena.rs` and `src/media.rs`: API and background image loading.

`slint-viewer --style fluent --auto-reload ui/app.slint` previews the layout without the Rust backend. Run the app to review it with live channels.

## Package the executable

```sh
cargo build --locked --release
strip --strip-all -o target/contact-sheet target/release/contact-sheet
```

The second command writes a stripped copy and leaves Cargo's build output intact.

Run the cache, pagination, browser command, and image regressions with `cargo test --locked`.

If you redistribute the app, review [Slint's desktop license options](https://slint.dev/pricing).
