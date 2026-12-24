# MD Vault

MD Vault is a native Linux desktop app for editing Markdown notes in place and reading local HTML pages. Open an ordinary folder as a vault; your notes stay plain files, with no database or extra metadata written into the folder.

Built in Rust with [Iced](https://iced.rs) and [Crux](https://redbadger.github.io/crux/).

![Rich editing in MD Vault](docs/screenshots/rich-editing.png)

## Screenshots

| First launch | Recent vaults |
| --- | --- |
| ![First launch](docs/screenshots/first-launch.png) | ![Recent vaults](docs/screenshots/recent-vaults.png) |

| Reading Markdown | Source editing |
| --- | --- |
| ![Reading Markdown](docs/screenshots/reading-markdown.png) | ![Editing Markdown source](docs/screenshots/source-editing.png) |

| Options | Read-only HTML |
| --- | --- |
| ![Options](docs/screenshots/options.png) | ![Read-only HTML viewer](docs/screenshots/html-viewer.png) |

| No document open | Compact window at 820 × 560 |
| --- | --- |
| ![Empty workspace](docs/screenshots/empty-workspace.png) | ![Compact editing layout](docs/screenshots/compact-window.png) |

## Features

- **Read first, edit on request.** Every document opens read-only. Press **Edit** or `Ctrl+Enter` to edit a Markdown note; standalone HTML pages are always read-only and never expose editing controls.
- **One Markdown source, two views.** Rich editing covers formatted text, links, lists, task items, quotes, code and tables. Source shows the exact Markdown, including frontmatter. Both share the same draft and undo history, and save in place without regenerating the file.
- **Safe saving.** Autosave is on by default and can be turned off in Options. Manual save is `Ctrl+S`. Writes are atomic, with conflict, reload and save-copy handling for changes made outside the app.
- **A vault, not a database.** Browse folders lazily, revisit recent vaults, and create Markdown notes and folders in context. HTML files have a distinct icon and lock marker in the tree.
- **Inert local HTML.** Standalone HTML pages are rendered as native read-only content. Scripts are not executed, and external resources are not fetched.
- **Local links and images.** Follow relative links, use `[[wiki links]]` between notes, and view vault-local raster images inline. A missing wiki-linked note can be created after confirmation.
- **Desktop settings.** Choose System, Light or Dark theme, wide or centered narrow note width, and autosave from the dedicated Options menu. Settings are stored in `$XDG_CONFIG_HOME/md-vault/config.json` (or `~/.config/md-vault/config.json`), outside the vault.
- **Works in a small window.** The toolbar, sidebar, dialogs and keyboard focus remain usable down to the 820 × 560 minimum window size.

## Installation

Prebuilt Linux x86-64 packages are attached to the [v0.1.0 release](https://github.com/kkazakov/md-vault/releases/tag/v0.1.0).

### Debian / Ubuntu

```bash
sudo apt install ./md-vault_0.1.0_amd64.deb
```

### Arch Linux

```bash
sudo pacman -U md-vault-0.1.0-1-x86_64.pkg.tar.zst
```

### AppImage

```bash
chmod +x md-vault-0.1.0-x86_64.AppImage
./md-vault-0.1.0-x86_64.AppImage
```

To add a desktop launcher and MIME associations for the AppImage:

```bash
./md-vault-0.1.0-x86_64.AppImage --integrate-desktop
```

## Usage

Choose **Open folder** on the start screen, select a recent vault, or pass a file directly:

```bash
md-vault path/to/note.md
```

Markdown and HTML open read-only. Use **Edit** to start editing a Markdown note, and **Done** to return to the rendered reading view. Switch between **Rich** and **Source** while editing; switching views never discards the draft.

Open **Options** with the gear button or `Ctrl+,` to change theme, note width and autosave. The sidebar can be resized by dragging its right edge, adjusted with the arrow keys when focused, or hidden with `Ctrl+\`.

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Open a folder |
| `Ctrl+N` / `Ctrl+Shift+N` | Create a note / create a folder |
| `Ctrl+Enter` | Enter or leave editing for a Markdown note |
| `Ctrl+S` | Save the current draft |
| `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / redo |
| `Ctrl+B` / `Ctrl+I` | Bold / italic in Rich mode |
| `Ctrl+E` / `Ctrl+Shift+X` | Inline code / strikethrough in Rich mode |
| `Ctrl+K` | Insert a link in Rich mode |
| `Ctrl+\` | Show or hide the sidebar |
| `Ctrl+,` | Open Options |
| `Ctrl+Q` | Quit |
| `Tab` / `Shift+Tab` | Move keyboard focus |
| `Arrow keys`, `Home`, `End`, `Enter`, `Space` | Navigate the file tree and focused controls |
| `Escape` | Close a dialog or prompt, or close Options |

## Build from source

Requires Linux x86-64 and Rust 1.92 or newer.

```bash
# Run locally with the optimized development profile
cargo run --locked -p desktop --bin md-vault

# Build an optimized binary at target/release/md-vault
cargo build --release --locked -p desktop --bin md-vault
```

Linux desktop libraries for X11/Wayland and xkbcommon are needed at build and runtime. The package dependencies are listed in `packaging/arch/PKGBUILD` and `tools/linux/deb.sh`.

To build the distributable Linux packages (`.deb`, Arch package and AppImage) and run their smoke tests in containers:

```bash
./tools/build_linux.sh all
```

This requires Docker or Podman; artifacts are written to `dist/`.

## Development

```bash
cargo test --locked --workspace
```

## Project layout

- `crates/document` — lossless Markdown parsing and edit transactions, link classification, and static HTML parsing. No filesystem or UI code.
- `crates/app` — Crux application state and policy: vaults, documents, editing, saves, conflicts, settings and dialogs. No widget or filesystem code.
- `crates/desktop` — Iced application shell, custom editor and HTML widgets, filesystem and watcher integration, CLI, desktop integration and packaging.
- `packaging/` — desktop entry, icons and Arch packaging metadata.
- `tools/` — containerized Linux packaging and smoke tests.
- `docs/screenshots/` — screenshots of the redesigned application.

## License

MIT
