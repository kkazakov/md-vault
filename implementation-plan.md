# MD Vault — implementation plan

**First target:** a Linux desktop proof of concept that opens an ordinary folder, edits Markdown in place and displays standalone HTML pages read-only. Deliver installable Linux packages before extending the same Rust application to Windows and macOS.

## 1. Scope and compatibility

MD Vault has one window, one active vault and one active document. **Every document opens read-only.** Markdown notes (`.md`) have an **Edit** toggle. HTML pages (`.html`, `.htm`) are always read-only and have no Edit button.

A vault is an existing local directory, not an import destination. The files on disk are authoritative. Opening a vault must not initialize Git, add metadata, create an app directory inside it or require an account, database or network connection.

**Match Tolaria’s editing behavior, not its implementation.** [Tolaria’s desktop architecture](https://github.com/refactoringhq/tolaria/blob/main/docs/ARCHITECTURE.md) uses Rust for filesystem operations, BlockNote for rich editing and CodeMirror for source editing. Its [Markdown adapter](https://github.com/refactoringhq/tolaria/blob/main/src/utils/richEditorMarkdown.ts) is TypeScript. Reusing the exact engine would contradict the Rust-only decision. Implement the agreed behavior independently in Rust, without a webview, JavaScript runtime or copied Tolaria code or branding.

The Linux scope includes creating notes and folders, editing existing notes, and viewing referenced local images. It excludes rename, move, delete, tabs, Git integration, sync, remote embeds, plugins and a general-purpose file viewer. Raw Markdown remains available for syntax outside the rich editor’s supported set.

## 2. Architecture and first feasibility check

Use one Cargo workspace with three responsibilities. Keep platform-specific work out of the editor and application logic.

| Component | Owns | Does not own |
| --- | --- | --- |
| `crates/app` — `crux_core` | Active vault, document kind and read/edit mode, recent vaults, tree state, settings, navigation, Markdown revisions, save and conflict decisions | Widgets, timers, filesystem calls |
| `crates/document` — Rust library | File classification, Markdown source ranges and edit transactions, undo/redo, static HTML parsing and link resolution rules | Filesystem access, desktop APIs or a second saved format |
| `crates/desktop` — Iced binary | Window, picker, splitter, tree, Markdown editor, read-only HTML viewer, text layout, focus, IME, clipboard, dialogs, file watching, disk I/O and OS launch requests | A second copy of application policy |

[Crux supports direct Rust shells](https://github.com/redbadger/crux#cross-platform-app-development-in-rust). Use its native core API, not an FFI bridge. The Iced update loop forwards user events to Crux, executes requested effects as tasks or subscriptions, and resolves results back into the core. Render from the resulting view model. Crux’s [notes example](https://github.com/redbadger/crux/tree/master/examples/notes) illustrates debounced saves, but its browser shell, Automerge storage and sync are not part of this design.

Use a vault generation, document identity and revision to associate work with its origin. Ignore obsolete scans, loads and render results. A save completion always belongs to the revision and path submitted, never whichever file is selected now. Keep cursor geometry and IME pre-edit state in the widget; pass edit transactions to the model. Share immutable document snapshots and visible block data rather than copying the whole note into every view update.

### Prove the editor before building the rest

Neither Crux nor a stock multiline input supplies a Tolaria-style editor. The first Linux experiment must exercise an Iced custom widget with shaped text, hit testing, caret placement, range selection, clipboard, undo and IME input. Evaluate `cosmic-text` for layout and `pulldown-cmark` with source offsets for parsing. Parser events alone are not a lossless editable source map.

Use a fixture with YAML comments, CRLF, repeated identical paragraphs, bold text, a task, a table containing an escaped pipe, non-ASCII text and an unfamiliar block. Verify the task and table cannot be changed on open. Press **Edit**, change the **second** repeated paragraph, toggle the task and edit one cell. Switch between Rich and Source, undo/redo, turn Edit off and reopen read-only. Compare the saved bytes against the expected localized edits. Also verify selection across differently styled runs and a composed character on Wayland and X11.

**Exit condition:** the intended ranges change, the remaining bytes match, and formatted text stays formatted under the caret. If the widget or mapping fails, resolve that constraint before expanding the UI. A preview beside a source editor does not satisfy this milestone.

## 3. Vault and workspace behavior

### Launch and navigation

- Normal launch always shows **Open Folder** and **Open Recent**. Never restore the last vault automatically. An explicit desktop file-open request bypasses this screen.
- Open Folder uses the OS directory picker. Validate and open the chosen root before replacing the current workspace. Cancelling or failing leaves the current workspace intact. Empty folders are valid vaults.
- Remember the last **10 distinct successfully opened vaults**, newest first. Reopening one moves it to the top. Deduplicate by resolved directory identity, not display name. Display the folder name and path; a missing vault can be retried or removed from the list without touching disk.
- Persist recents, autosave, note width and splitter position in the platform’s per-user app config directory, outside the vault. On Linux respect `XDG_CONFIG_HOME`. Keep filesystem paths in their native representation; never use a lossy display label as a path key.

### Two-pane layout

The left pane shows the vault root, **New Note**, **New Folder** and a scrollable tree. The right pane initially offers note creation or selection. A draggable vertical divider resizes both panes. Start the tree at 280 logical pixels, remember the last width, and clamp it on resize so neither pane becomes inaccessible. Support keyboard adjustment of the focused divider.

Open notes in **Wide** mode by default: use the available editor width with 24 logical pixels of side padding, not a narrow centered column. Offer a narrower reading width as an app preference. Resizing reflows prose without changing stored line breaks; wide tables and code blocks scroll horizontally. Never write layout settings into frontmatter.

### Discovery and creation

1. Enumerate directory entries off the UI thread, starting at the root and loading children on expansion. Show ordinary subfolders first, including empty ones, then `.md`, `.html` and `.htm` files together. Sort each group by case-insensitive name with the original name as a stable tie-breaker. Distinguish HTML pages with a read-only icon and accessible label. Do not read document bodies to construct the tree.
2. A single folder click toggles expansion without changing the open document. A single file click opens the rendered document **read-only** in the right pane. Highlight the active file. Use the same selection logic for keyboard navigation and links; expand ancestors to reveal the target.
3. Use one literal suffix allowlist for the tree, launch arguments and document links: `.md`, `.html`, `.htm`. Reject `.markdown`, `.txt`, `.md.bak`, `.html.bak` and other suffixes. Never follow symlinks or directory junctions through the vault. Report inaccessible branches locally rather than failing the entire vault.
4. Create in the selected folder, the selected document’s parent or the root when nothing is selected. Show the destination. **New Note creates Markdown only.** Accept one valid filename component; append `.md` if omitted and reject HTML filenames. Reject traversal, separators, invalid platform names and collisions. Use exclusive creation, never a check followed by a truncating write.
5. Reveal the new folder or open the new empty note read-only with keyboard focus on **Edit**. Do not inject a title or YAML. When leaving a dirty note, complete the save decision in section 5 before creating another note.

## 4. Markdown editing and HTML viewing

### Markdown: read first, edit on request

- **Read mode** is the default for every Markdown open, including tree selection, links, new notes and desktop Open With. Show the formatted note, a **Read-only** indicator and an unpressed **Edit** toggle in the right-pane toolbar. Allow scrolling, selection, copying and link navigation. Task boxes and table cells are not interactive editing controls in this mode.
- **Press Edit** to start editing the current note in place. Show the toggle as pressed, indicate **Editing**, reveal the editing controls and focus the rich editor. Preserve the reading position and selection where possible. Do not reload or modify the file just to enter edit mode.
- **Press Edit again** from Rich or Source to return to the formatted read-only view after resolving any unsaved changes as described in section 5. Preserve the reading position. Never persist edit mode or carry it into another document.
- Enforce the mode in Crux, not just by hiding controls. Only an actively edited Markdown note accepts content changes, including typing, paste, drop, undo/redo, formatting, task toggles and table edits. A read-only document cannot initiate a save.

### Markdown editing: one source, two views

Keep the current Markdown source as the only editable document. Both views use the same revision and undo history. Parse into blocks and inline spans with source byte ranges. Retain the original encoding marker, line endings, whitespace, delimiters and trailing newline state. Reject invalid UTF-8 with a clear error rather than saving replacement characters.

- **Rich**, the initial editing view: show formatted content even when the caret enters it. Support Markdown typing shortcuts, selection formatting, headings, bold, italic, strikethrough, links, ordered and unordered lists, interactive task boxes, blockquotes, inline code and fenced code. Provide undo/redo, cut/copy/paste and keyboard shortcuts for common formatting.
- **Source**: show exact editable Markdown, including YAML frontmatter. Toggle without saving, resetting history or losing a pending edit. Map the selection to the corresponding source range or nearest valid caret position.
- **Tables**: render pipe tables as editable cells. Support cell navigation, row/column insertion and removal, escaped pipes and alignment markers. Editing text in one cell must not reformat the whole table.
- **Unsupported constructs**: preserve opaque ranges verbatim and expose them in source mode. Do not execute embedded HTML or scripts. Keep YAML intact unless explicitly edited in source mode.

For each rich operation, map the visible selection to the smallest safe source range. Apply a reversible patch and reparse enough surrounding context to verify the intended structure. Expand to a containing block only when the operation changes that structure. Never regenerate the document from a rendered tree. If a change cannot be represented safely, keep the draft, suspend autosave for that unresolved edit and offer source editing with the attempted text available. Opening, focusing or switching views alone must not dirty a note.

### Standalone HTML: read-only pages

Open `.html` and `.htm` directly as rendered pages in the wide right pane, with a visible **Read-only** label. Allow scrolling, text selection and copying. Do not expose a source editor, formatting tools or save commands. HTML embedded in Markdown keeps the existing Markdown behavior; this viewer is only for standalone pages.

Parse HTML off the UI thread with a Rust HTML parser such as `html5ever`. Convert supported elements to inert Iced text and layout blocks: headings, paragraphs, emphasis, lists, quotes, code, tables, links and vault-local raster images. Use the app’s typography, not browser CSS. Preserve readable text from unknown formatting elements. If parsing fails, show a read-only error, never an editable fallback.

Ignore scripts, event handlers, styles, forms, frames, embedded objects, base URL overrides and redirects. Do not execute code, load external resources or dispatch arbitrary URLs to the OS. Only validated local links and images may cause file reads. Opening or scrolling a page must not change its contents or modification time.

### Links and local images

- Resolve relative document links from the current file’s directory. Open all targets read-only, even when following a link from an editing session. Keep wiki links Markdown-only: resolve `[[folder/Note]]` from the vault root; for `[[Note]]`, prefer a sibling, then a unique vault-wide Markdown filename match. Support `[[Note|label]]`. Find candidates by filename on demand, including collapsed folders. Ask the user to choose when multiple candidates remain.
- A missing wiki link offers **Create note** with the proposed in-vault path and **Cancel**. Never create on the initial click. On confirmation, use the normal exclusive creation and navigation flow. Do not silently create missing directories or overwrite a file that appeared meanwhile.
- Display supported raster images inline, read-only, only when referenced by the open note or HTML page. Resolve relative to that document, confine reads to the vault and bound decoded image size. Show alt text for missing, unsafe or unsupported images. Never list, import, edit or copy images into the vault, fetch remote URLs or rewrite image paths.
- Centralize path checks for tree selection, creation, links, images and saves. Resolve paths relative to an opened vault root; prevent escapes through `..`, symlink swaps or platform-specific aliases. Revalidate at the actual file operation, not just when rendering the tree.

## 5. Saving and external changes

**Only Markdown can be written.** Keep HTML pages outside the edit, dirty-state, undo and autosave paths. Enforce this in the core and at the filesystem boundary: creation, Save and Save a Copy must never target HTML. Switching from a dirty note to an HTML page follows the same save rules as switching notes. If an open HTML page changes on disk, refresh the view; if removed, show that it is unavailable without recreating it.

**Autosave is on by default** for Markdown edits. Persist a global on/off setting. While editing, show `Unsaved`, `Saving`, `Saved`, `Conflict` or a specific write error. Manual Save (`Ctrl+S`, `Cmd+S` on macOS) works in edit mode regardless of the preference. Entering and leaving edit mode without changes must not schedule a write or show a save prompt.

| Event | Required behavior |
| --- | --- |
| Content changes | Advance the revision. When enabled, restart a one-second idle timer. Ignore obsolete timer callbacks. Disabling autosave cancels pending timers; re-enabling schedules a dirty note. |
| Save starts | Capture the note identity, immutable source revision and expected disk version. Allow one write at a time per note. Coalesce newer edits, never queue a write for every keystroke. |
| Save completes | Advance the saved baseline only for the written snapshot. If newer edits exist, remain dirty and schedule the next eligible save. Never clear a newer draft. |
| Turn Edit off, switch document or vault, follow a link, accept Open With, or quit | With autosave on, flush and wait for the latest revision. With it off, offer **Save / Discard / Cancel** for unsaved edits. Discard restores the saved content. A failed save, unresolved conflict or cancellation keeps the original note in edit mode with its draft intact. Invalidate pending save timers when leaving edit mode. |
| External edit | Reload a clean note. For a dirty note, stop autosave and offer **Save a Copy**, **Reload Disk** with explicit discard confirmation, or **Keep Editing** without clearing the conflict. Never silently overwrite or recreate a deleted note. |
| Permission error, disk full or failed replacement | Keep the draft and dirty state, explain the failure and offer retry or a new `.md` copy. Do not report success or navigate away. |

Use a filesystem watcher to refresh affected tree branches and detect external changes. Treat notifications as hints: compare current disk content with the last acknowledged baseline before replacing it, including when a watcher event was missed. Recognize the app’s own completed writes by content and identity, not by ignoring all events for a fixed time.

Write a temporary file in the same directory, preserve applicable permissions, flush and sync it, recheck the destination and atomically replace it using the platform’s replacement primitive. Sync the parent directory where supported. Clean up failed temporary writes. Atomic replacement prevents torn files; it is not a compare-and-swap against an unrelated writer. Test concurrent saves and document the residual race between the last check and replacement.

## 6. Packaging and platform integration

### Linux first

Use `MD Vault` as the display name and `md-vault` as the executable. Design an original, recognizable icon for light and dark desktops. Provide a scalable SVG master and raster sizes from 16 to 512 pixels. Use one stable application ID for the desktop entry basename, hicolor icon name, Wayland app ID and matching X11 window class/`StartupWMClass` so the launcher and running window group together.

Install a freedesktop `.desktop` entry with `Type=Application`, `Exec=md-vault %f`, `Terminal=false`, a themed icon, appropriate categories and `MimeType=text/markdown;text/html;`. Register **Open With** for local documents without changing default handlers or claiming browser URL schemes. Validate the actual suffix, not just the reported MIME type.

Forward a second launch’s file request to the active instance using per-user IPC. If the supported file is inside the current vault, reveal it there. Otherwise open its parent as the vault. Apply the same dirty-note checks and read-only opening behavior as in-app navigation. Handle spaces, Unicode and literal shell characters as path data, never shell commands.

### `tools/build_linux.sh`

Plan one executable Bash entry point: `tools/build_linux.sh [all|deb|arch|appimage]`, defaulting to `all`. Start with Linux x86-64. Derive the version from Cargo metadata and use the locked Rust dependency graph. Check prerequisites, use isolated distro-appropriate build environments and stage outputs under `dist/`. Do not install packages on the host or require a root build. Return nonzero if any requested artifact fails.

| Target | Build and acceptance requirements |
| --- | --- |
| `deb` | Build against a compatible Debian/Ubuntu baseline, derive runtime dependencies and produce an `amd64.deb` with the binary, desktop entry and icons. Install and launch on clean Debian and Ubuntu systems. |
| `arch` | Supply a `PKGBUILD` and run `makepkg` as an unprivileged user in a clean Arch environment. Produce a pacman-installable `.pkg.tar.zst` with the same desktop assets. |
| `appimage` | Stage an AppDir with `AppRun`, desktop entry, icons and required non-system libraries. Build a runnable `.AppImage` on a conservative glibc baseline. Verify standalone launch and opt-in per-user desktop integration using the actual AppImage path. Do not modify the desktop on first launch. |

Validate desktop metadata and inspect package contents. On Wayland and X11, check launcher search, dock grouping, file-manager Open With, and opening a second file while a note is dirty. Verify uninstall or removal of integration leaves vault files untouched.

### Windows and macOS after Linux acceptance

Reuse the Crux core, document library and Iced UI. Isolate OS differences in paths, config directories, dialogs, file watching, atomic replacement, shortcuts, activation and packaging. Run portable document and core tests on all three platforms from the start.

- **Windows:** package an installer with an `.ico` derived from the master icon, Start menu entry and optional Open With registration for `.md`, `.html` and `.htm`. Test Unicode and long paths, locked files, case collisions and second-instance forwarding.
- **macOS:** package an `.app` with `.icns`, bundle identifier and document declarations for Markdown (editor) and HTML (viewer). Handle Finder open events and Command shortcuts. Verify Apple silicon and Intel builds, then sign and notarize for distribution.

## 7. Delivery sequence and acceptance gates

Each milestone ends in a demonstrable user workflow. The first is a feasibility check, not a substitute for the complete Linux release.

| Order | Deliverable | Pass condition |
| --- | --- | --- |
| 1 | Linux editor experiment | The section 2 fixture passes exact-byte comparisons, selection, IME, table editing and undo across both modes. |
| 2 | Vault picker and workspace | Open 11 folders, revisit one and restart. Exactly 10 distinct recent paths remain in order. Verify an empty vault, duplicate folder names, a missing recent path, nested expansion, folders-first sorting, mixed `.md`/`.html`/`.htm` filtering and a remembered splitter. |
| 3 | Safe editing and creation | Create a folder and note, reject a duplicate, press Edit in Wide mode and reopen in an unrelated text editor. Verify idle and manual saves, disabling autosave mid-timer, switching while saving, failed writes, external replacement and deletion. |
| 4 | Rich editing and HTML viewing | Exercise supported Markdown constructs, raw edits, wiki links, confirmed creation and local images. Open both HTML suffixes from the tree and links. Verify read-only behavior, blocked scripts and remote or out-of-vault loads, external refresh and navigation from a dirty note. |
| 5 | Linux release | Build all three targets with the single script. Install or run each artifact outside the development machine. Verify Open With, Markdown editing and read-only HTML viewing on Debian, Ubuntu and Arch. |
| 6 | Windows and macOS releases | Repeat the vault, editor, save-safety and desktop-open checks against the packaged applications on each OS. |

### Read-only and Edit acceptance checks

- Open each supported file type from the tree, a link and Open With. In read mode, try typing, pasting, toggling a task, editing a table and pressing Save. Wait past the autosave delay. Expect no content change, write request or modification-time change. Only Markdown offers **Edit**.
- Toggle Edit on and off without changes. Expect no prompt or disk write. Change a note and exit from both Rich and Source with autosave enabled. The read-only view must show the saved revision, even when an older save was already in flight.
- With autosave disabled, verify **Save**, **Discard** and **Cancel** separately. Simulate a failed save and an external conflict. Cancellation or failure must retain the draft in edit mode. After a successful exit, reopen the same note and navigate to another: both start read-only.

Use deterministic Crux event/effect tests for navigation and out-of-order saves, byte-level fixtures for Markdown preservation, temporary directories for real filesystem operations, and packaged-app smoke tests for desktop behavior. Treat any write from read mode, HTML write, silent data loss, write outside the vault or unintended whole-note rewrite as a release blocker.
