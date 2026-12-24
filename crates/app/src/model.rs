//! Internal model for the Crux application core.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use document::classify::DocumentKind;
use document::html::HtmlDocument;
use document::markdown::{
    BlockKind, InlineFormat, MarkdownDocument, MarkdownSnapshot, ParsedDoc,
};

use crate::types::{
    ConflictDisk, DirEntryInfo, DiskVersion, EntryKind, FileFingerprint, NoteWidthMode,
    SaveStatus, ShellOp, ThemePreference, TreeRow, TreeRowKind, VaultInfo, ViewMode,
};

pub const RECENTS_LIMIT: usize = 10;
pub const SPLITTER_MIN: f32 = 160.0;
pub const SPLITTER_MAX: f32 = 720.0;
pub const DEFAULT_SPLITTER: f32 = 280.0;
pub const AUTOSAVE_DELAY_MS: u64 = 1000;

pub struct Model {
    pub config_loaded: bool,
    pub initial_file: Option<PathBuf>,
    pub recents: Vec<PathBuf>,
    pub recent_errors: HashMap<PathBuf, String>,
    pub autosave: bool,
    pub note_width: NoteWidthMode,
    pub theme: ThemePreference,
    pub splitter: f32,
    pub vault: Option<Vault>,
    pub doc: Option<Doc>,
    pub modal: Option<Modal>,
    pub notice: Option<String>,
    pub pending_leave: Option<Intent>,
    pub pending_open: Option<PendingOpen>,
    pub pending_vault: Option<PendingVault>,
    pub pending_file_inspect: Option<PendingFileInspect>,
    pub pending_create: Option<PendingCreate>,
    pub pending_copy: Option<PendingCopy>,
    pub pending_wiki: Option<PendingWiki>,
    pub doc_seq: u64,
    pub token_seq: u64,
    pub focus_edit_seq: u64,
    pub config_save_error_reported: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            config_loaded: false,
            initial_file: None,
            recents: Vec::new(),
            recent_errors: HashMap::new(),
            autosave: true,
            note_width: NoteWidthMode::Wide,
            theme: ThemePreference::System,
            splitter: DEFAULT_SPLITTER,
            vault: None,
            doc: None,
            modal: None,
            notice: None,
            pending_leave: None,
            pending_open: None,
            pending_vault: None,
            pending_file_inspect: None,
            pending_create: None,
            pending_copy: None,
            pending_wiki: None,
            doc_seq: 0,
            token_seq: 0,
            focus_edit_seq: 0,
            config_save_error_reported: false,
        }
    }
}

impl Model {
    pub fn next_token(&mut self) -> u64 {
        self.token_seq += 1;
        self.token_seq
    }

    pub fn next_doc_key(&mut self) -> u64 {
        self.doc_seq += 1;
        self.doc_seq
    }

    pub fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(message.into());
    }

    pub fn vault_gen(&self) -> u64 {
        self.vault.as_ref().map(|v| v.generation).unwrap_or(0)
    }

    pub fn markdown_doc(&self) -> Option<&MarkdownState> {
        match self.doc.as_ref() {
            Some(Doc::Markdown(m)) => Some(m),
            _ => None,
        }
    }

    pub fn markdown_doc_mut(&mut self) -> Option<&mut MarkdownState> {
        match self.doc.as_mut() {
            Some(Doc::Markdown(m)) => Some(m),
            _ => None,
        }
    }

    pub fn html_doc(&self) -> Option<&HtmlState> {
        match self.doc.as_ref() {
            Some(Doc::Html(h)) => Some(h),
            _ => None,
        }
    }

    pub fn html_doc_mut(&mut self) -> Option<&mut HtmlState> {
        match self.doc.as_mut() {
            Some(Doc::Html(h)) => Some(h),
            _ => None,
        }
    }

    /// Add a canonical vault path to the recents list.
    pub fn remember_recent(&mut self, root: &Path) {
        self.recents.retain(|p| p != root);
        self.recents.insert(0, root.to_path_buf());
        if self.recents.len() > RECENTS_LIMIT {
            self.recents.truncate(RECENTS_LIMIT);
        }
        self.recent_errors.remove(root);
    }

    pub fn remove_recent(&mut self, path: &Path) {
        self.recents.retain(|p| p != path);
        self.recent_errors.remove(path);
    }
}

#[derive(Debug, Clone)]
pub struct Vault {
    pub root: PathBuf,
    pub name: String,
    pub generation: u64,
    /// Loaded directory state. Root is always present once the vault opens.
    pub dirs: HashMap<PathBuf, DirState>,
    /// Expanded folders (root is implicitly always expanded).
    pub expanded: HashSet<PathBuf>,
    pub selected: Option<PathBuf>,
    pub active: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct DirState {
    pub children: Option<Vec<Entry>>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub kind: EntryKind,
}

impl Vault {
    pub fn new(info: &VaultInfo, generation: u64) -> Self {
        let mut dirs = HashMap::new();
        dirs.insert(
            info.root.clone(),
            DirState {
                children: None,
                loading: true,
                error: None,
            },
        );
        Self {
            root: info.root.clone(),
            name: info.name.clone(),
            generation,
            dirs,
            expanded: HashSet::new(),
            selected: None,
            active: None,
        }
    }

    pub fn dir_label(&self, dir: &Path) -> String {
        if dir == self.root {
            "Vault root".to_owned()
        } else {
            relative_label(&self.root, dir)
        }
    }

    pub fn is_folder(&self, path: &Path) -> bool {
        if self.dirs.contains_key(path) {
            return true;
        }
        self.dirs.values().any(|state| {
            state.children.as_ref().is_some_and(|children| {
                children
                    .iter()
                    .any(|entry| entry.path == path && entry.kind == EntryKind::Folder)
            })
        })
    }

    pub fn target_dir(&self) -> PathBuf {
        match &self.selected {
            Some(path) if self.is_folder(path) => path.clone(),
            Some(path) => path.parent().map(Path::to_path_buf).unwrap_or_else(|| self.root.clone()),
            None => self.root.clone(),
        }
    }

    pub fn target_dir_label(&self) -> String {
        self.dir_label(&self.target_dir())
    }

    pub fn ensure_dir(&mut self, dir: &Path) {
        let root = self.root.clone();
        let expanded = &mut self.expanded;
        self.dirs.entry(dir.to_path_buf()).or_insert_with(|| DirState {
            children: None,
            loading: false,
            error: None,
        });
        if dir != root {
            expanded.insert(dir.to_path_buf());
        }
    }

    /// Request a directory listing if it has not been loaded yet.
    pub fn request_dir_if_needed(
        &mut self,
        dir: &Path,
        effects: &mut Vec<ShellOp>,
    ) {
        self.ensure_dir(dir);
        if let Some(state) = self.dirs.get_mut(dir) {
            if state.children.is_none() && !state.loading && state.error.is_none() {
                state.loading = true;
                effects.push(ShellOp::ListDir {
                    vault_gen: self.generation,
                    root: self.root.clone(),
                    dir: dir.to_path_buf(),
                    refresh: false,
                });
            }
        }
    }

    pub fn request_dir_refresh(&mut self, dir: &Path, effects: &mut Vec<ShellOp>) {
        self.ensure_dir(dir);
        if let Some(state) = self.dirs.get_mut(dir) {
            if !state.loading {
                state.loading = true;
                effects.push(ShellOp::ListDir {
                    vault_gen: self.generation,
                    root: self.root.clone(),
                    dir: dir.to_path_buf(),
                    refresh: true,
                });
            }
        }
    }

    /// Expand every ancestor of `path` and load directories as needed.
    pub fn reveal_path(&mut self, path: &Path, effects: &mut Vec<ShellOp>) {
        if !path.starts_with(&self.root) || path == self.root {
            return;
        }
        self.active = Some(path.to_path_buf());
        self.selected = Some(path.to_path_buf());
        let rel = match path.strip_prefix(&self.root) {
            Ok(r) => r,
            Err(_) => return,
        };
        let mut ancestors: Vec<PathBuf> = Vec::new();
        let mut current = self.root.clone();
        ancestors.push(current.clone());
        let comps: Vec<_> = rel.components().collect();
        // All components except the final file/folder name are ancestors.
        for comp in comps.iter().take(comps.len().saturating_sub(1)) {
            if let std::path::Component::Normal(part) = comp {
                current.push(part);
                ancestors.push(current.clone());
            }
        }
        for dir in ancestors {
            self.expand_dir(&dir, effects);
        }
    }

    /// Reveal and select a directory (expanding it and its ancestors).
    pub fn reveal_dir(&mut self, dir: &Path, effects: &mut Vec<ShellOp>) {
        if !dir.starts_with(&self.root) {
            return;
        }
        self.selected = Some(dir.to_path_buf());
        let rel = match dir.strip_prefix(&self.root) {
            Ok(r) => r,
            Err(_) => return,
        };
        let mut ancestors: Vec<PathBuf> = Vec::new();
        let mut current = self.root.clone();
        ancestors.push(current.clone());
        for comp in rel.components() {
            if let std::path::Component::Normal(part) = comp {
                current.push(part);
                ancestors.push(current.clone());
            }
        }
        if dir != self.root {
            self.ensure_dir(dir);
            self.expanded.insert(dir.to_path_buf());
        }
        for ancestor in ancestors {
            self.expand_dir(&ancestor, effects);
        }
    }

    pub fn expand_dir(&mut self, dir: &Path, effects: &mut Vec<ShellOp>) {
        if !dir.starts_with(&self.root) {
            return;
        }
        if dir != self.root {
            self.ensure_dir(dir);
            self.expanded.insert(dir.to_path_buf());
        }
        self.request_dir_if_needed(dir, effects);
    }

    pub fn toggle_dir(&mut self, dir: &Path, effects: &mut Vec<ShellOp>) {
        if dir == self.root || !dir.starts_with(&self.root) {
            return;
        }
        if self.expanded.contains(dir) {
            self.expanded.remove(dir);
        } else {
            self.ensure_dir(dir);
            self.expanded.insert(dir.to_path_buf());
            self.request_dir_if_needed(dir, effects);
        }
    }

    pub fn entry_kind(&self, path: &Path) -> Option<EntryKind> {
        if self.dirs.contains_key(path) {
            return Some(EntryKind::Folder);
        }
        for state in self.dirs.values() {
            if let Some(children) = &state.children {
                if let Some(e) = children.iter().find(|e| e.path == path) {
                    return Some(e.kind);
                }
            }
        }
        document::classify::classify_path(path).map(|kind| match kind {
            DocumentKind::Markdown => EntryKind::Markdown,
            DocumentKind::Html => EntryKind::Html,
        })
    }

    pub fn apply_listing(
        &mut self,
        dir: &Path,
        entries: Vec<DirEntryInfo>,
    ) {
        let old_children = self
            .dirs
            .get(dir)
            .and_then(|s| s.children.clone())
            .unwrap_or_default();
        let mut filtered: Vec<Entry> = entries
            .into_iter()
            .filter(|entry| {
                if entry.path.parent() != Some(dir)
                    || !entry.path.starts_with(&self.root)
                    || entry.path == dir
                    || entry.name.is_empty()
                    || entry.name.contains('/')
                    || entry.name.contains('\0')
                {
                    return false;
                }
                match entry.kind {
                    EntryKind::Folder => true,
                    EntryKind::Markdown => {
                        document::classify::classify_path(&entry.path)
                            == Some(DocumentKind::Markdown)
                    }
                    EntryKind::Html => {
                        document::classify::classify_path(&entry.path)
                            == Some(DocumentKind::Html)
                    }
                }
            })
            .map(|entry| Entry {
                path: entry.path,
                name: entry.name,
                kind: entry.kind,
            })
            .collect();
        sort_entries(&mut filtered);
        let new_paths: HashSet<PathBuf> = filtered.iter().map(|e| e.path.clone()).collect();
        for old in &old_children {
            if old.kind == EntryKind::Folder && !new_paths.contains(&old.path) {
                self.drop_subtree(&old.path);
            }
        }
        let state = self.dirs.entry(dir.to_path_buf()).or_default();
        state.children = Some(filtered);
        state.loading = false;
        state.error = None;
    }

    fn drop_subtree(&mut self, path: &Path) {
        self.expanded.remove(path);
        if let Some(state) = self.dirs.remove(path) {
            if let Some(children) = state.children {
                for child in children {
                    if child.kind == EntryKind::Folder {
                        self.drop_subtree(&child.path);
                    }
                }
            }
        }
    }

    pub fn flatten(&self) -> Vec<TreeRow> {
        let mut rows = Vec::new();
        let root_state = self.dirs.get(&self.root);
        if let Some(state) = root_state {
            if let Some(children) = &state.children {
                for entry in children {
                    self.push_entry(entry, 0, &mut rows);
                }
            } else if let Some(err) = &state.error {
                rows.push(TreeRow {
                    path: self.root.clone(),
                    name: err.clone(),
                    depth: 0,
                    kind: TreeRowKind::Error,
                    expanded: false,
                    selected: false,
                    active: false,
                    message: Some(err.clone()),
                });
            } else if state.loading {
                rows.push(TreeRow {
                    path: self.root.clone(),
                    name: "Loading…".to_owned(),
                    depth: 0,
                    kind: TreeRowKind::Loading,
                    expanded: false,
                    selected: false,
                    active: false,
                    message: None,
                });
            }
        }
        rows
    }

    fn push_entry(&self, entry: &Entry, depth: u16, rows: &mut Vec<TreeRow>) {
        let is_folder = entry.kind == EntryKind::Folder;
        let expanded = is_folder && self.expanded.contains(&entry.path);
        rows.push(TreeRow {
            path: entry.path.clone(),
            name: entry.name.clone(),
            depth,
            kind: match entry.kind {
                EntryKind::Folder => TreeRowKind::Folder,
                EntryKind::Markdown => TreeRowKind::Markdown,
                EntryKind::Html => TreeRowKind::Html,
            },
            expanded,
            selected: self.selected.as_deref() == Some(entry.path.as_path()),
            active: self.active.as_deref() == Some(entry.path.as_path()),
            message: None,
        });
        if expanded {
            if let Some(state) = self.dirs.get(&entry.path) {
                if let Some(children) = &state.children {
                    for child in children {
                        self.push_entry(child, depth + 1, rows);
                    }
                } else if let Some(err) = &state.error {
                    rows.push(TreeRow {
                        path: entry.path.clone(),
                        name: err.clone(),
                        depth: depth + 1,
                        kind: TreeRowKind::Error,
                        expanded: false,
                        selected: false,
                        active: false,
                        message: Some(err.clone()),
                    });
                } else if state.loading {
                    rows.push(TreeRow {
                        path: entry.path.clone(),
                        name: "Loading…".to_owned(),
                        depth: depth + 1,
                        kind: TreeRowKind::Loading,
                        expanded: false,
                        selected: false,
                        active: false,
                        message: None,
                    });
                }
            }
            if let Some(err) = self.dirs.get(&entry.path).and_then(|s| s.error.as_ref()) {
                if self
                    .dirs
                    .get(&entry.path)
                    .and_then(|s| s.children.as_ref())
                    .is_some()
                {
                    rows.push(TreeRow {
                        path: entry.path.clone(),
                        name: err.clone(),
                        depth: depth + 1,
                        kind: TreeRowKind::Error,
                        expanded: false,
                        selected: false,
                        active: false,
                        message: Some(err.clone()),
                    });
                }
            }
        }
    }

    pub fn selectable_rows(&self) -> Vec<PathBuf> {
        self.flatten()
            .into_iter()
            .filter(|row| {
                matches!(
                    row.kind,
                    TreeRowKind::Folder | TreeRowKind::Markdown | TreeRowKind::Html
                )
            })
            .map(|row| row.path)
            .collect()
    }
}

pub fn relative_path(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| path.to_path_buf())
}

pub fn relative_label(root: &Path, path: &Path) -> String {
    let rel = relative_path(root, path);
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    parts.join("/")
}

pub fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        let a_folder = match a.kind {
            EntryKind::Folder => 0,
            _ => 1,
        };
        let b_folder = match b.kind {
            EntryKind::Folder => 0,
            _ => 1,
        };
        a_folder
            .cmp(&b_folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Collect unique image sources from a parsed Markdown document in order.
pub fn collect_markdown_images(parsed: &ParsedDoc) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |src: &str| {
        if !src.is_empty() && !out.iter().any(|s: &String| s == src) {
            out.push(src.to_owned());
        }
    };
    for block in &parsed.blocks {
        match &block.kind {
            BlockKind::Paragraph { content, .. } | BlockKind::Heading { content, .. } => {
                for image in &content.images {
                    push(&image.src);
                }
            }
            BlockKind::Table(table) => {
                for cell in table.head.cells.iter().chain(
                    table.rows.iter().flat_map(|r| r.cells.iter()),
                ) {
                    for image in &cell.content.images {
                        push(&image.src);
                    }
                }
            }
            BlockKind::Image(image) => push(&image.src),
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Documents
// ---------------------------------------------------------------------------

pub enum Doc {
    Markdown(MarkdownState),
    Html(HtmlState),
}

impl Doc {
    pub fn doc_key(&self) -> u64 {
        match self {
            Doc::Markdown(m) => m.doc_key,
            Doc::Html(h) => h.doc_key,
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Doc::Markdown(m) => &m.path,
            Doc::Html(h) => &h.path,
        }
    }
}

pub struct MarkdownState {
    pub doc_key: u64,
    pub vault_gen: u64,
    pub path: PathBuf,
    pub name: String,
    pub relative: String,
    pub base_dir: PathBuf,
    pub base_dir_label: String,
    pub document: MarkdownDocument,
    pub snapshot: MarkdownSnapshot,
    /// Revision of the last acknowledged baseline.
    pub saved_revision: u64,
    pub baseline_bytes: Vec<u8>,
    pub disk_version: Option<DiskVersion>,
    pub editing: bool,
    pub view_mode: ViewMode,
    pub selection: (usize, usize),
    pub pending_format: Option<InlineFormat>,
    pub link_prompt: Option<String>,
    pub timer_seq: u64,
    pub save_in_flight: Option<SaveInFlight>,
    pub save_again: bool,
    pub conflict: Option<ConflictDisk>,
    pub save_error: Option<String>,
    pub unavailable: Option<String>,
    pub image_sources: Vec<String>,
}

pub struct SaveInFlight {
    pub token: u64,
    pub revision: u64,
    pub bytes: Vec<u8>,
}

impl SaveInFlight {
    pub fn fingerprint(&self) -> FileFingerprint {
        FileFingerprint::of(&self.bytes)
    }
}

impl MarkdownState {
    pub fn is_dirty(&self) -> bool {
        self.document.revision() != self.saved_revision
    }

    pub fn status(&self, autosave: bool) -> SaveStatus {
        if self.conflict.is_some() {
            SaveStatus::Conflict
        } else if self.save_error.is_some() {
            SaveStatus::Error
        } else if self.save_in_flight.is_some() {
            SaveStatus::Saving
        } else if self.is_dirty() {
            if autosave {
                SaveStatus::Unsaved
            } else {
                SaveStatus::Unsaved
            }
        } else {
            SaveStatus::Saved
        }
    }

    pub fn clamp_selection(&mut self) {
        let len = self.document.source().len();
        self.selection = (
            self.selection.0.min(len),
            self.selection.1.min(len),
        );
    }
}

pub struct HtmlState {
    pub doc_key: u64,
    pub vault_gen: u64,
    pub path: PathBuf,
    pub name: String,
    pub relative: String,
    pub base_dir: PathBuf,
    pub base_dir_label: String,
    pub page: Arc<HtmlDocument>,
    pub bytes: Vec<u8>,
    pub disk_version: Option<DiskVersion>,
    pub revision: u64,
    pub unavailable: Option<String>,
    pub image_sources: Vec<String>,
}

// ---------------------------------------------------------------------------
// Dialog / leave intents
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum CreateOrigin {
    NewNoteDialog,
    Wiki { target: String, proposed: PathBuf },
}

#[derive(Debug, Clone)]
pub enum Intent {
    ExitEdit,
    OpenDoc { path: PathBuf, created: bool },
    OpenVault { info: VaultInfo, open_file: Option<PathBuf> },
    CreateNote { dir: PathBuf, name: String, origin: CreateOrigin },
    Quit,
}

#[derive(Debug, Clone)]
pub enum VaultRequestSource {
    OpenFolder,
    Recent(PathBuf),
    OsFile(PathBuf),
}

pub struct PendingVault {
    pub token: u64,
    pub source: VaultRequestSource,
}

pub struct PendingOpen {
    pub token: u64,
    pub vault_gen: u64,
    pub path: PathBuf,
    pub created: bool,
}

pub struct PendingFileInspect {
    pub token: u64,
}

pub enum CreateKind {
    Note { origin: CreateOrigin },
    Folder,
}

pub struct PendingCreate {
    pub token: u64,
    pub kind: CreateKind,
    pub dir: PathBuf,
    pub name: String,
}

pub struct PendingCopy {
    pub token: u64,
    pub dir: PathBuf,
    pub name: String,
    pub bytes: Vec<u8>,
}

pub struct PendingWiki {
    pub token: u64,
    pub target: String,
}

#[derive(Clone)]
pub enum Modal {
    NewNote {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    NewFolder {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    Unsaved {
        error: Option<String>,
    },
    SaveError {
        message: String,
    },
    Conflict {
        message: String,
        deleted: bool,
    },
    ReloadConfirm,
    SaveCopy {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    WikiMissing {
        target: String,
        proposed: PathBuf,
        error: Option<String>,
    },
    WikiChoose {
        target: String,
        candidates: Vec<PathBuf>,
    },
}

impl MarkdownState {
    pub fn conflict_disk(&self) -> Option<&ConflictDisk> {
        self.conflict.as_ref()
    }
}

pub fn name_from_path(path: &Path) -> String {
    display_name(path)
}

pub fn base_dir_for(root: &Path, path: &Path) -> PathBuf {
    path.parent()
        .filter(|p| p.starts_with(root))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf())
}

pub fn base_dir_label(root: &Path, base_dir: &Path) -> String {
    if base_dir == root {
        "Vault root".to_owned()
    } else {
        relative_label(root, base_dir)
    }
}

