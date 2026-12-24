//! Public types shared between the Crux core and the desktop shell.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crux_core::capability::Operation;
use document::classify::DocumentKind;
use document::html::HtmlDocument;
use document::markdown::{EditTransaction, InlineFormat, MarkdownSnapshot};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Rich,
    Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NoteWidthMode {
    #[default]
    Wide,
    Narrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeRowKind {
    Folder,
    Markdown,
    Html,
    Loading,
    Error,
}

#[derive(Debug, Clone)]
pub struct TreeRow {
    pub path: PathBuf,
    /// Display name. Synthetic Loading/Error rows carry their message here.
    pub name: String,
    pub depth: u16,
    pub kind: TreeRowKind,
    pub expanded: bool,
    pub selected: bool,
    pub active: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStatus {
    Saved,
    Unsaved,
    Saving,
    Conflict,
    Error,
}

#[derive(Debug, Clone)]
pub struct MarkdownView {
    pub doc_key: u64,
    pub path: PathBuf,
    pub name: String,
    pub relative: String,
    pub snapshot: MarkdownSnapshot,
    pub editing: bool,
    pub view_mode: ViewMode,
    pub selection: (usize, usize),
    pub pending_format: Option<InlineFormat>,
    pub status: SaveStatus,
    pub can_undo: bool,
    pub can_redo: bool,
    pub link_prompt: Option<String>,
    pub unavailable: Option<String>,
    pub base_dir: PathBuf,
    pub base_dir_label: String,
    pub image_sources: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct HtmlView {
    pub doc_key: u64,
    pub path: PathBuf,
    pub name: String,
    pub relative: String,
    pub page: Arc<HtmlDocument>,
    pub unavailable: Option<String>,
    pub revision: u64,
    pub base_dir: PathBuf,
    pub base_dir_label: String,
    pub image_sources: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum DocumentView {
    Markdown(MarkdownView),
    Html(HtmlView),
}

#[derive(Debug, Clone)]
pub struct VaultView {
    pub root: PathBuf,
    pub name: String,
    pub tree: Vec<TreeRow>,
    pub target_dir_label: String,
}

#[derive(Debug, Clone)]
pub struct RecentView {
    pub path: PathBuf,
    pub name: String,
    pub path_display: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SettingsView {
    pub autosave: bool,
    pub note_width: NoteWidthMode,
    pub splitter_width: f32,
    pub theme: ThemePreference,
}

#[derive(Debug, Clone)]
pub struct WikiCandidateView {
    pub path: PathBuf,
    pub relative: String,
}

#[derive(Debug, Clone)]
pub enum ModalView {
    NewNote {
        dir_label: String,
        name: String,
        error: Option<String>,
    },
    NewFolder {
        dir_label: String,
        name: String,
        error: Option<String>,
    },
    Unsaved {
        note_name: String,
        error: Option<String>,
    },
    SaveError {
        note_name: String,
        message: String,
    },
    Conflict {
        note_name: String,
        message: String,
        deleted: bool,
    },
    ReloadConfirm {
        note_name: String,
    },
    SaveCopy {
        note_name: String,
        dir_label: String,
        name: String,
        error: Option<String>,
    },
    WikiMissing {
        target: String,
        proposed_label: String,
        error: Option<String>,
    },
    WikiChoose {
        target: String,
        candidates: Vec<WikiCandidateView>,
    },
}

#[derive(Debug, Clone)]
pub struct ViewModel {
    pub config_loaded: bool,
    pub recents: Vec<RecentView>,
    pub vault: Option<VaultView>,
    pub document: Option<DocumentView>,
    pub modal: Option<ModalView>,
    pub settings: SettingsView,
    pub notice: Option<String>,
    /// Incremented when a newly created note opens read-only so the shell
    /// can move keyboard focus to its Edit button.
    pub focus_edit_seq: u64,
}

// ---------------------------------------------------------------------------
// Shell operations and results
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    pub len: u64,
    pub hash: u64,
}

impl FileFingerprint {
    pub fn of(bytes: &[u8]) -> Self {
        // FNV-1a 64-bit: stable across runs and platforms.
        let mut hash: u64 = 0xcbf29ce484222325;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        Self {
            len: bytes.len() as u64,
            hash,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskVersion {
    pub len: u64,
    pub modified_secs: u64,
    pub modified_nanos: u32,
}

#[derive(Debug, Clone)]
pub struct LoadedFile {
    pub bytes: Vec<u8>,
    pub version: DiskVersion,
    pub html: Option<HtmlDocument>,
}

#[derive(Debug, Clone)]
pub struct DirEntryInfo {
    pub path: PathBuf,
    pub name: String,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    Markdown,
    Html,
}

#[derive(Debug, Clone)]
pub struct VaultInfo {
    pub root: PathBuf,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum ConflictDisk {
    Modified {
        bytes: Vec<u8>,
        version: DiskVersion,
    },
    Deleted,
}

#[derive(Debug, Clone)]
pub enum SaveOutcome {
    Saved {
        version: DiskVersion,
        fingerprint: FileFingerprint,
    },
    Conflict {
        disk: ConflictDisk,
    },
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct SavedCopyInfo {
    pub path: PathBuf,
    pub version: DiskVersion,
}

#[derive(Debug, Clone)]
pub enum CopyOutcome {
    Saved(SavedCopyInfo),
    Exists,
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum CreateError {
    Exists,
    Invalid(String),
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum DiskCheckError {
    Missing,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct DiskSnapshot {
    pub bytes: Vec<u8>,
    pub version: DiskVersion,
    /// Parsed HTML page when the checked document is HTML.
    pub html: Option<Result<Arc<HtmlDocument>, String>>,
}

#[derive(Debug, Clone)]
pub enum WikiResolution {
    Found(PathBuf),
    Candidates(Vec<PathBuf>),
    Missing { proposed: PathBuf },
}

impl Operation for ShellOp {
    type Output = ShellResult;
}

#[derive(Debug, Clone)]
pub enum ShellOp {
    LoadConfig,
    SaveConfig {
        config: ConfigFile,
    },
    PickFolder,
    InspectVault {
        token: u64,
        path: PathBuf,
    },
    InspectOpenFile {
        token: u64,
        path: PathBuf,
    },
    ListDir {
        vault_gen: u64,
        root: PathBuf,
        dir: PathBuf,
        refresh: bool,
    },
    WatchVault {
        vault_gen: u64,
        root: PathBuf,
    },
    LoadDocument {
        token: u64,
        vault_gen: u64,
        root: PathBuf,
        path: PathBuf,
        kind: DocumentKind,
    },
    AtomicSave {
        token: u64,
        doc_key: u64,
        revision: u64,
        vault_gen: u64,
        root: PathBuf,
        path: PathBuf,
        bytes: Vec<u8>,
        expected: FileFingerprint,
    },
    SaveCopy {
        token: u64,
        root: PathBuf,
        dir: PathBuf,
        name: String,
        bytes: Vec<u8>,
    },
    CreateNote {
        token: u64,
        vault_gen: u64,
        root: PathBuf,
        dir: PathBuf,
        name: String,
    },
    CreateFolder {
        token: u64,
        vault_gen: u64,
        root: PathBuf,
        dir: PathBuf,
        name: String,
    },
    CheckDisk {
        doc_key: u64,
        vault_gen: u64,
        root: PathBuf,
        path: PathBuf,
        kind: DocumentKind,
    },
    ResolveWiki {
        token: u64,
        vault_gen: u64,
        root: PathBuf,
        base_dir: PathBuf,
        target: String,
    },
    ScheduleSaveTimer {
        doc_key: u64,
        revision: u64,
        token: u64,
        delay_ms: u64,
    },
    Quit,
}

#[derive(Debug, Clone)]
pub enum ShellResult {
    ConfigLoaded {
        result: Result<Option<ConfigFile>, String>,
    },
    ConfigSaved {
        result: Result<(), String>,
    },
    FolderPicked {
        path: Option<PathBuf>,
    },
    VaultInspected {
        token: u64,
        result: Result<VaultInfo, String>,
    },
    OpenFileInspected {
        token: u64,
        path: PathBuf,
        result: Result<PathBuf, String>,
    },
    DirListed {
        vault_gen: u64,
        dir: PathBuf,
        refresh: bool,
        result: Result<Vec<DirEntryInfo>, String>,
    },
    DocumentLoaded {
        token: u64,
        vault_gen: u64,
        path: PathBuf,
        kind: DocumentKind,
        result: Result<LoadedFile, String>,
    },
    SaveFinished {
        token: u64,
        doc_key: u64,
        revision: u64,
        path: PathBuf,
        outcome: SaveOutcome,
    },
    CopyFinished {
        token: u64,
        dir: PathBuf,
        name: String,
        outcome: CopyOutcome,
    },
    NoteCreated {
        token: u64,
        vault_gen: u64,
        dir: PathBuf,
        name: String,
        result: Result<PathBuf, CreateError>,
    },
    FolderCreated {
        token: u64,
        vault_gen: u64,
        dir: PathBuf,
        name: String,
        result: Result<PathBuf, CreateError>,
    },
    DiskChecked {
        doc_key: u64,
        vault_gen: u64,
        path: PathBuf,
        result: Result<DiskSnapshot, DiskCheckError>,
    },
    WikiResolved {
        token: u64,
        vault_gen: u64,
        target: String,
        result: Result<WikiResolution, String>,
    },
    TimerFired {
        doc_key: u64,
        revision: u64,
        token: u64,
    },
    QuitAcknowledged,
    Ack,
}

#[derive(Debug, Clone)]
pub enum EditorInput {
    SelectionChanged { anchor: usize, head: usize },
    Edit(EditTransaction),
    Undo,
    Redo,
    ToggleFormat(InlineFormat),
    LinkRequested,
    ToggleTask { block: usize },
    OpenLink { dest: String, wiki: bool },
    Save,
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Space,
    Home,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedChoice {
    Save,
    Discard,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    SaveCopy,
    ReloadDisk,
    KeepEditing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveErrorChoice {
    Retry,
    SaveCopy,
    Cancel,
}

#[derive(Debug, Clone)]
pub enum UserEvent {
    Started {
        initial_file: Option<PathBuf>,
    },
    OpenFolder,
    OpenRecent(PathBuf),
    RemoveRecent(PathBuf),
    DismissNotice,
    NewNoteDialog,
    NewFolderDialog,
    ModalInput(String),
    NewNoteSubmit,
    NewFolderSubmit,
    ModalCancel,
    UnsavedChoice(UnsavedChoice),
    ConflictChoice(ConflictChoice),
    ReloadConfirm(bool),
    SaveErrorChoice(SaveErrorChoice),
    SaveCopySubmit,
    WikiCreateConfirm,
    WikiChoose(usize),
    ToggleEdit,
    SetViewMode(ViewMode),
    EditorInput {
        doc_key: u64,
        input: EditorInput,
    },
    ToolbarFormat(InlineFormat),
    ToolbarLink,
    ToolbarUndo,
    ToolbarRedo,
    ToolbarSave,
    LinkPromptChanged(String),
    LinkPromptSubmit,
    LinkPromptCancel,
    LinkClicked {
        doc_key: u64,
        dest: String,
        wiki: bool,
    },
    SetAutosave(bool),
    SetNoteWidth(NoteWidthMode),
    SetThemePreference(ThemePreference),
    SplitterChanged(f32),
    SplitterNudge(f32),
    TreeRowClicked(PathBuf),
    TreeKey(TreeKey),
    RequestQuit,
    WindowFocused,
    WatcherHint {
        vault_gen: u64,
        paths: Vec<PathBuf>,
    },
    OsOpenFile {
        path: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub enum Event {
    User(UserEvent),
    Shell(ShellResult),
}

// ---------------------------------------------------------------------------
// Configuration persistence
// ---------------------------------------------------------------------------

/// Losslessly stored path for the JSON config file. On Unix the raw
/// `OsStr` bytes are hex-encoded so non-UTF-8 paths round-trip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPath {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unix_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl StoredPath {
    pub fn from_path(path: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bytes = path.as_os_str().as_bytes();
            let mut hex = String::with_capacity(bytes.len() * 2);
            const DIGITS: &[u8; 16] = b"0123456789abcdef";
            for b in bytes {
                hex.push(DIGITS[(b >> 4) as usize] as char);
                hex.push(DIGITS[(b & 0x0f) as usize] as char);
            }
            Self {
                unix_hex: Some(hex),
                path: None,
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                unix_hex: None,
                path: Some(path.to_string_lossy().into_owned()),
            }
        }
    }

    pub fn to_path(&self) -> Option<PathBuf> {
        if let Some(hex) = &self.unix_hex {
            let bytes = hex_decode(hex)?;
            #[cfg(unix)]
            {
                use std::ffi::OsString;
                use std::os::unix::ffi::OsStringExt;
                return Some(PathBuf::from(OsString::from_vec(bytes)));
            }
            #[cfg(not(unix))]
            {
                return String::from_utf8(bytes).ok().map(PathBuf::from);
            }
        }
        self.path.as_ref().map(PathBuf::from)
    }
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        out.push(digit(pair[0])? * 16 + digit(pair[1])?);
    }
    Some(out)
}

fn default_autosave() -> bool {
    true
}

fn default_splitter() -> f32 {
    280.0
}

fn default_note_width() -> NoteWidthMode {
    NoteWidthMode::Wide
}

fn default_theme() -> ThemePreference {
    ThemePreference::System
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigFile {
    #[serde(default = "default_autosave")]
    pub autosave: bool,
    #[serde(default = "default_note_width")]
    pub note_width: NoteWidthMode,
    #[serde(default = "default_theme")]
    pub theme: ThemePreference,
    #[serde(default = "default_splitter")]
    pub splitter_width: f32,
    #[serde(default)]
    pub recents: Vec<StoredPath>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            autosave: true,
            note_width: NoteWidthMode::Wide,
            theme: ThemePreference::System,
            splitter_width: 280.0,
            recents: Vec::new(),
        }
    }
}
