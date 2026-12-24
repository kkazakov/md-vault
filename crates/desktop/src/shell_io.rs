//! Host-side filesystem, config, watcher, IPC and image loading operations.
//!
//! All policy decisions live in the Crux core; these functions revalidate
//! paths at the moment of the operation and never follow symlinks inside a
//! vault.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use app::{
    ConfigFile, ConflictDisk, CopyOutcome, CreateError, DirEntryInfo, DiskCheckError,
    DiskSnapshot, DiskVersion, EntryKind, FileFingerprint, LoadedFile, SavedCopyInfo,
    SaveOutcome, VaultInfo, WikiResolution,
};
use document::classify::{
    DocumentKind, classify_path, validate_new_folder_name, validate_new_note_name,
};
use document::html::parse_html;
use document::links::{LinkKind, classify_link_destination, resolve_local_relative, wiki_target_path};

pub const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_IMAGE_FILE_BYTES: u64 = 40 * 1024 * 1024;

#[derive(Debug, Clone)]
pub enum BridgeEvent {
    IpcOpen(Option<PathBuf>),
    WatcherHint { vault_gen: u64, paths: Vec<PathBuf> },
}

#[derive(Debug, Clone)]
pub enum ImageOutcome {
    Ready {
        handle: iced::widget::image::Handle,
        width: u32,
        height: u32,
    },
    Unavailable(String),
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("md-vault").join("config.json")
}

pub fn load_config() -> Result<Option<ConfigFile>, String> {
    let path = config_path();
    match std::fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes)
                .map_err(|_| "settings file is not valid UTF-8".to_owned())?;
            match serde_json::from_str::<ConfigFile>(&text) {
                Ok(config) => Ok(Some(config)),
                Err(err) => Err(err.to_string()),
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

pub fn save_config(config: &ConfigFile) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_vec_pretty(config).map_err(|e| e.to_string())?;
    atomic_replace_simple(&path, &data)
}

fn atomic_replace_simple(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let (temp_path, mut file) = unique_temp_for(path).map_err(|e| e.to_string())?;
    let mut guard = TempGuard::new(temp_path.clone());
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    std::fs::rename(&temp_path, path).map_err(|e| e.to_string())?;
    guard.disarm();
    if let Some(parent) = path.parent() {
        sync_dir(parent);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Path validation helpers
// ---------------------------------------------------------------------------

fn disk_version(meta: &std::fs::Metadata) -> DiskVersion {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    DiskVersion {
        len: meta.len(),
        modified_secs: modified.map(|d| d.as_secs()).unwrap_or(0),
        modified_nanos: modified.map(|d| d.subsec_nanos()).unwrap_or(0),
    }
}

fn validate_dir_inside_vault(root: &Path, dir: &Path) -> Result<(), String> {
    if !dir.starts_with(root) {
        return Err("That folder is outside the vault.".to_owned());
    }
    let canon = std::fs::canonicalize(dir)
        .map_err(|e| format!("Could not access folder: {e}"))?;
    if canon != dir {
        return Err("That folder resolves through a symbolic link.".to_owned());
    }
    let meta = std::fs::metadata(dir).map_err(|e| format!("Could not access folder: {e}"))?;
    if !meta.is_dir() {
        return Err("That path is not a folder.".to_owned());
    }
    Ok(())
}

fn validate_existing_file(root: &Path, path: &Path) -> Result<std::fs::Metadata, String> {
    if !path.starts_with(root) || path == root {
        return Err("That file is outside the vault.".to_owned());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "That path has no parent folder.".to_owned())?;
    validate_dir_inside_vault(root, parent)?;
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Could not read file: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Symbolic links and special files are not opened.".to_owned());
    }
    Ok(meta)
}

fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("Could not read file: {e}"))?;
    if meta.len() > limit as u64 {
        return Err("This file is too large to open.".to_owned());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read file: {e}"))?;
    if bytes.len() > limit {
        return Err("This file is too large to open.".to_owned());
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Vault / file inspection and directory listing
// ---------------------------------------------------------------------------

pub fn inspect_vault(path: &Path) -> Result<VaultInfo, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|e| format!("Could not open folder: {e}"))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| format!("Could not open folder: {e}"))?;
    if !meta.is_dir() {
        return Err("That path is not a folder.".to_owned());
    }
    // Validate readability now, before replacing the current workspace.
    std::fs::read_dir(&canonical).map_err(|e| format!("Could not read folder: {e}"))?;
    let name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| canonical.to_string_lossy().into_owned());
    Ok(VaultInfo {
        root: canonical,
        name,
    })
}

pub fn inspect_open_file(path: &Path) -> Result<PathBuf, String> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("Could not resolve current folder: {e}"))?
            .join(path)
    };
    if classify_path(&path).is_none() {
        return Err(
            "MD Vault opens Markdown (.md) and HTML (.html, .htm) files only.".to_owned(),
        );
    }
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|e| format!("Could not open file: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("Symbolic links are not opened.".to_owned());
    }
    if !meta.is_file() {
        return Err("That path is not a regular file.".to_owned());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "That path has no parent folder.".to_owned())?;
    let canon_parent = std::fs::canonicalize(parent)
        .map_err(|e| format!("Could not open file: {e}"))?;
    let name = path
        .file_name()
        .ok_or_else(|| "That path has no file name.".to_owned())?;
    let canonical = canon_parent.join(name);
    if classify_path(&canonical).is_none() {
        return Err(
            "MD Vault opens Markdown (.md) and HTML (.html, .htm) files only.".to_owned(),
        );
    }
    let meta = std::fs::symlink_metadata(&canonical)
        .map_err(|e| format!("Could not open file: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("That path is not a regular file.".to_owned());
    }
    Ok(canonical)
}

pub fn list_dir(root: &Path, dir: &Path) -> Result<Vec<DirEntryInfo>, String> {
    validate_dir_inside_vault(root, dir)?;
    let reader = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut entries = Vec::new();
    for entry in reader {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().into_owned();
        if file_type.is_dir() {
            entries.push(DirEntryInfo {
                path,
                name,
                kind: EntryKind::Folder,
            });
        } else if file_type.is_file() {
            if let Some(kind) = classify_path(&path) {
                entries.push(DirEntryInfo {
                    path,
                    name,
                    kind: match kind {
                        DocumentKind::Markdown => EntryKind::Markdown,
                        DocumentKind::Html => EntryKind::Html,
                    },
                });
            }
        }
    }
    Ok(entries)
}

pub fn load_document(root: &Path, path: &Path, kind: DocumentKind) -> Result<LoadedFile, String> {
    let meta = validate_existing_file(root, path)?;
    if classify_path(path) != Some(kind) {
        return Err("The file suffix does not match this document type.".to_owned());
    }
    let bytes = read_limited(path, MAX_FILE_BYTES)?;
    let version = disk_version(&meta);
    let html = if kind == DocumentKind::Html {
        Some(parse_html(&bytes).map_err(|e| format!("This page could not be displayed: {e}"))?)
    } else {
        None
    };
    Ok(LoadedFile {
        bytes,
        version,
        html,
    })
}

pub fn check_disk(root: &Path, path: &Path, kind: DocumentKind) -> Result<DiskSnapshot, DiskCheckError> {
    if !path.starts_with(root) {
        return Err(DiskCheckError::Failed("File is outside the vault.".to_owned()));
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(DiskCheckError::Missing);
        }
        Err(err) => return Err(DiskCheckError::Failed(err.to_string())),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(DiskCheckError::Failed(
            "The path is no longer a regular file.".to_owned(),
        ));
    }
    if let Err(err) = validate_existing_file(root, path) {
        return Err(DiskCheckError::Failed(err));
    }
    let bytes = read_limited(path, MAX_FILE_BYTES)
        .map_err(DiskCheckError::Failed)?;
    let version = disk_version(&meta);
    let html = if kind == DocumentKind::Html {
        Some(
            parse_html(&bytes)
                .map(Arc::new)
                .map_err(|e| e.to_string()),
        )
    } else {
        None
    };
    Ok(DiskSnapshot {
        bytes,
        version,
        html,
    })
}

// ---------------------------------------------------------------------------
// Atomic save / copy / create
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempGuard {
    path: PathBuf,
    armed: bool,
}

impl TempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn unique_temp_for(path: &Path) -> std::io::Result<(PathBuf, File)> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    for _ in 0..64 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(
            ".{name}.md-vault-{}-{counter}.tmp",
            std::process::id()
        );
        let temp_path = parent.join(temp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Could not allocate a temporary file name.",
    ))
}

fn sync_dir(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

struct DestinationState {
    bytes: Vec<u8>,
    fingerprint: FileFingerprint,
    version: DiskVersion,
    permissions: std::fs::Permissions,
}

fn read_destination(path: &Path) -> Result<Option<DestinationState>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Could not inspect destination: {err}")),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("The destination is no longer a regular file.".to_owned());
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err("The file on disk is too large to replace safely.".to_owned());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read destination: {e}"))?;
    let fingerprint = FileFingerprint::of(&bytes);
    let version = disk_version(&meta);
    Ok(Some(DestinationState {
        bytes,
        fingerprint,
        version,
        permissions: meta.permissions(),
    }))
}

/// Atomically replace a Markdown file.
///
/// The destination is checked against `expected` immediately before writing
/// and again just before the rename. A concurrent writer can still race the
/// final check and replacement; this is the documented residual race.
pub fn atomic_save(root: &Path, path: &Path, bytes: &[u8], expected: FileFingerprint) -> SaveOutcome {
    if classify_path(path) != Some(DocumentKind::Markdown) {
        return SaveOutcome::Failed("Only Markdown files can be saved.".to_owned());
    }
    if !path.starts_with(root) || path == root {
        return SaveOutcome::Failed("Refusing to save outside the vault.".to_owned());
    }
    let Some(parent) = path.parent() else {
        return SaveOutcome::Failed("The destination has no parent folder.".to_owned());
    };
    if let Err(err) = validate_dir_inside_vault(root, parent) {
        return SaveOutcome::Failed(err);
    }
    let current = match read_destination(path) {
        Ok(Some(state)) => state,
        Ok(None) => {
            return SaveOutcome::Conflict {
                disk: ConflictDisk::Deleted,
            };
        }
        Err(err) => return SaveOutcome::Failed(err),
    };
    if current.fingerprint != expected {
        if current.bytes == bytes {
            return SaveOutcome::Saved {
                version: current.version,
                fingerprint: current.fingerprint,
            };
        }
        return SaveOutcome::Conflict {
            disk: ConflictDisk::Modified {
                bytes: current.bytes,
                version: current.version,
            },
        };
    }
    let permissions = current.permissions;
    let (temp_path, mut file) = match unique_temp_for(path) {
        Ok(pair) => pair,
        Err(err) => return SaveOutcome::Failed(format!("Could not create temporary file: {err}")),
    };
    let mut guard = TempGuard::new(temp_path.clone());
    if let Err(err) = file.set_permissions(permissions) {
        return SaveOutcome::Failed(format!("Could not preserve file permissions: {err}"));
    }
    if let Err(err) = file.write_all(bytes) {
        return SaveOutcome::Failed(format!("Could not write temporary file: {err}"));
    }
    if let Err(err) = file.flush() {
        return SaveOutcome::Failed(format!("Could not flush temporary file: {err}"));
    }
    if let Err(err) = file.sync_all() {
        return SaveOutcome::Failed(format!("Could not sync temporary file: {err}"));
    }
    drop(file);

    // Recheck the destination immediately before replacing it.
    let recheck = match read_destination(path) {
        Ok(Some(state)) => state,
        Ok(None) => {
            return SaveOutcome::Conflict {
                disk: ConflictDisk::Deleted,
            };
        }
        Err(err) => return SaveOutcome::Failed(err),
    };
    if recheck.fingerprint != expected && recheck.bytes != bytes {
        return SaveOutcome::Conflict {
            disk: ConflictDisk::Modified {
                bytes: recheck.bytes,
                version: recheck.version,
            },
        };
    }

    if let Err(err) = std::fs::rename(&temp_path, path) {
        return SaveOutcome::Failed(format!("Could not replace file: {err}"));
    }
    guard.disarm();
    sync_dir(parent);
    let final_meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) => return SaveOutcome::Failed(format!("Saved, but could not verify file: {err}")),
    };
    SaveOutcome::Saved {
        version: disk_version(&final_meta),
        fingerprint: FileFingerprint::of(bytes),
    }
}

pub fn save_copy(root: &Path, dir: &Path, name: &str, bytes: &[u8]) -> CopyOutcome {
    let final_name = match validate_new_note_name(name) {
        Ok(name) => name,
        Err(err) => return CopyOutcome::Failed(err.to_string()),
    };
    if let Err(err) = validate_dir_inside_vault(root, dir) {
        return CopyOutcome::Failed(err);
    }
    let target = dir.join(&final_name);
    if !target.starts_with(root)
        || target.parent() != Some(dir)
        || classify_path(&target) != Some(DocumentKind::Markdown)
    {
        return CopyOutcome::Failed("Refusing to save a copy outside the vault.".to_owned());
    }
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&target) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return CopyOutcome::Exists;
        }
        Err(err) => return CopyOutcome::Failed(err.to_string()),
    };
    if let Err(err) = file
        .write_all(bytes)
        .and_then(|_| file.flush())
        .and_then(|_| file.sync_all())
    {
        let _ = std::fs::remove_file(&target);
        return CopyOutcome::Failed(err.to_string());
    }
    drop(file);
    sync_dir(dir);
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) => return CopyOutcome::Failed(err.to_string()),
    };
    CopyOutcome::Saved(SavedCopyInfo {
        path: target,
        version: disk_version(&meta),
    })
}

pub fn create_note(root: &Path, dir: &Path, name: &str) -> Result<PathBuf, CreateError> {
    let validated = validate_new_note_name(name).map_err(|e| CreateError::Invalid(e.to_string()))?;
    if validated != name {
        return Err(CreateError::Invalid("Invalid note name.".to_owned()));
    }
    validate_dir_inside_vault(root, dir).map_err(CreateError::Failed)?;
    let path = dir.join(name);
    if !path.starts_with(root)
        || path.parent() != Some(dir)
        || classify_path(&path) != Some(DocumentKind::Markdown)
    {
        return Err(CreateError::Invalid(
            "Refusing to create a file outside the vault.".to_owned(),
        ));
    }
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            if let Err(err) = file.flush().and_then(|_| file.sync_all()) {
                let _ = std::fs::remove_file(&path);
                return Err(CreateError::Failed(err.to_string()));
            }
            sync_dir(dir);
            Ok(path)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(CreateError::Exists)
        }
        Err(err) => Err(CreateError::Failed(err.to_string())),
    }
}

pub fn create_folder(root: &Path, dir: &Path, name: &str) -> Result<PathBuf, CreateError> {
    let validated =
        validate_new_folder_name(name).map_err(|e| CreateError::Invalid(e.to_string()))?;
    if validated != name {
        return Err(CreateError::Invalid("Invalid folder name.".to_owned()));
    }
    validate_dir_inside_vault(root, dir).map_err(CreateError::Failed)?;
    let path = dir.join(name);
    if !path.starts_with(root) || path.parent() != Some(dir) {
        return Err(CreateError::Invalid(
            "Refusing to create a folder outside the vault.".to_owned(),
        ));
    }
    match std::fs::create_dir(&path) {
        Ok(()) => {
            sync_dir(dir);
            Ok(path)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(CreateError::Exists)
        }
        Err(err) => Err(CreateError::Failed(err.to_string())),
    }
}

// ---------------------------------------------------------------------------
// Wiki resolution
// ---------------------------------------------------------------------------

fn check_markdown_file(root: &Path, candidate: &Path) -> Option<PathBuf> {
    if !candidate.starts_with(root)
        || candidate == root
        || classify_path(candidate) != Some(DocumentKind::Markdown)
    {
        return None;
    }
    let parent = candidate.parent()?;
    if validate_dir_inside_vault(root, parent).is_err() {
        return None;
    }
    let meta = std::fs::symlink_metadata(candidate).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    if canon_parent != parent {
        return None;
    }
    Some(canon_parent.join(candidate.file_name()?))
}

fn scan_markdown_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let reader = match std::fs::read_dir(&dir) {
            Ok(reader) => reader,
            Err(err) => {
                if dir == root {
                    return Err(err.to_string());
                }
                continue;
            }
        };
        for entry in reader.flatten() {
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() && classify_path(&path) == Some(DocumentKind::Markdown) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

pub fn resolve_wiki(
    root: &Path,
    base_dir_rel: &Path,
    target: &str,
) -> Result<WikiResolution, String> {
    let wiki_rel = wiki_target_path(target)
        .ok_or_else(|| "That wiki link target is not valid.".to_owned())?;
    if classify_path(&wiki_rel) != Some(DocumentKind::Markdown) {
        return Err("Wiki links only open Markdown notes.".to_owned());
    }
    let base_dir = {
        let candidate = root.join(base_dir_rel);
        if validate_dir_inside_vault(root, &candidate).is_ok() {
            candidate
        } else {
            root.to_path_buf()
        }
    };
    if target.contains('/') {
        let candidate = root.join(&wiki_rel);
        return Ok(match check_markdown_file(root, &candidate) {
            Some(found) => WikiResolution::Found(found),
            None => WikiResolution::Missing { proposed: candidate },
        });
    }
    let file_name = wiki_rel
        .file_name()
        .ok_or_else(|| "That wiki link target is not valid.".to_owned())?
        .to_os_string();
    let sibling = base_dir.join(&file_name);
    if let Some(found) = check_markdown_file(root, &sibling) {
        return Ok(WikiResolution::Found(found));
    }
    let all = scan_markdown_files(root)?;
    let exact: Vec<PathBuf> = all
        .iter()
        .filter(|path| path.file_name() == Some(file_name.as_os_str()))
        .cloned()
        .collect();
    let mut candidates = if !exact.is_empty() {
        exact
    } else {
        let wanted = file_name.to_string_lossy().to_lowercase();
        all.into_iter()
            .filter(|path| {
                path.file_name()
                    .map(|n| n.to_string_lossy().to_lowercase() == wanted)
                    .unwrap_or(false)
            })
            .collect()
    };
    candidates.sort();
    candidates.dedup();
    match candidates.len() {
        0 => Ok(WikiResolution::Missing { proposed: sibling }),
        1 => Ok(WikiResolution::Found(candidates.remove(0))),
        _ => Ok(WikiResolution::Candidates(candidates)),
    }
}

// ---------------------------------------------------------------------------
// Image loading
// ---------------------------------------------------------------------------

pub fn load_image(root: &Path, base_dir: &Path, src: &str) -> Result<(iced::widget::image::Handle, u32, u32), String> {
    let base_rel = base_dir
        .strip_prefix(root)
        .map_err(|_| "The image folder is outside the vault.".to_owned())?;
    let relative = match classify_link_destination(src).kind {
        LinkKind::Local { relative, .. } => relative,
        _ => return Err("External or absolute images are disabled.".to_owned()),
    };
    let rel = resolve_local_relative(base_rel, &relative)
        .ok_or_else(|| "The image path is outside the vault.".to_owned())?;
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp") {
        return Err("Unsupported image type.".to_owned());
    }
    let path = root.join(&rel);
    let meta = validate_existing_file(root, &path)?;
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err("Image is too large to display.".to_owned());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("Could not read image: {e}"))?;
    let format = image::guess_format(&bytes)
        .map_err(|_| "Unsupported or corrupt image.".to_owned())?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
            | image::ImageFormat::Bmp
    ) {
        return Err("Unsupported image type.".to_owned());
    }
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes.as_slice()), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| format!("Could not decode image: {e}"))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 40_000_000 {
        return Err("Image dimensions are too large.".to_owned());
    }
    let rgba = decoded.to_rgba8();
    let handle = iced::widget::image::Handle::from_rgba(width, height, rgba.into_raw());
    Ok((handle, width, height))
}

// ---------------------------------------------------------------------------
// Watcher
// ---------------------------------------------------------------------------

pub fn spawn_watcher(
    root: PathBuf,
    vault_gen: u64,
    tx: iced::futures::channel::mpsc::UnboundedSender<BridgeEvent>,
) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    std::thread::spawn(move || {
        let (raw_tx, raw_rx) = std::sync::mpsc::channel::<notify::Result<notify::Event>>();
        let event_kinds = notify::EventKindMask::CREATE
            | notify::EventKindMask::REMOVE
            | notify::EventKindMask::MODIFY_DATA
            | notify::EventKindMask::MODIFY_NAME;
        let config = notify::Config::default().with_event_kinds(event_kinds);
        let mut watcher = match <notify::RecommendedWatcher as notify::Watcher>::new(
            move |res: notify::Result<notify::Event>| {
                // Reads and metadata checks must not look like content edits.
                if let Ok(event) = &res
                    && !is_content_event(&event.kind)
                {
                    return;
                }
                let _ = raw_tx.send(res);
            },
            config,
        ) {
            Ok(watcher) => watcher,
            Err(_) => return,
        };
        if notify::Watcher::watch(&mut watcher, &root, notify::RecursiveMode::Recursive).is_err() {
            return;
        }
        loop {
            if stop_thread.load(Ordering::Relaxed) {
                break;
            }
            let mut pending: Vec<PathBuf> = Vec::new();
            match raw_rx.recv_timeout(Duration::from_millis(150)) {
                Ok(Ok(event)) => {
                    for path in event.paths {
                        if !pending.contains(&path) {
                            pending.push(path);
                        }
                    }
                }
                Ok(Err(_)) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if !pending.is_empty() {
                        let _ = tx.unbounded_send(BridgeEvent::WatcherHint {
                            vault_gen,
                            paths: std::mem::take(&mut pending),
                        });
                    }
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            // Debounce bursts of filesystem events.
            while let Ok(Ok(event)) = raw_rx.recv_timeout(Duration::from_millis(80)) {
                for path in event.paths {
                    if !pending.contains(&path) {
                        pending.push(path);
                    }
                }
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
            }
            if !pending.is_empty() {
                let _ = tx.unbounded_send(BridgeEvent::WatcherHint {
                    vault_gen,
                    paths: pending,
                });
            }
        }
        drop(watcher);
    });
    stop
}

fn is_content_event(kind: &notify::EventKind) -> bool {
    !matches!(
        kind,
        notify::EventKind::Access(_)
            | notify::EventKind::Modify(notify::event::ModifyKind::Metadata(_))
    )
}

// ---------------------------------------------------------------------------
// Single-instance IPC
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn current_uid() -> u32 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                if let Some(token) = rest.split_whitespace().next() {
                    if let Ok(uid) = token.parse() {
                        return uid;
                    }
                }
            }
        }
    }
    0
}

#[cfg(not(unix))]
fn current_uid() -> u32 {
    0
}

pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() && dir.is_dir() {
            return dir.join(format!("md-vault-{}.sock", current_uid()));
        }
    }
    std::env::temp_dir().join(format!("md-vault-{}.sock", current_uid()))
}

pub struct IpcServer {
    pub socket_path: PathBuf,
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[cfg(unix)]
fn ipc_send(path: Option<&Path>) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::UnixStream;
    let sock = socket_path();
    let Ok(mut stream) = UnixStream::connect(&sock) else {
        return false;
    };
    let bytes: &[u8] = path
        .map(|p| p.as_os_str().as_bytes())
        .unwrap_or(&[]);
    let kind: u8 = if path.is_some() { 1 } else { 0 };
    let mut frame = Vec::with_capacity(5 + bytes.len());
    frame.push(kind);
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(bytes);
    if stream.write_all(&frame).is_err() {
        return false;
    }
    let _ = stream.flush();
    true
}

#[cfg(not(unix))]
fn ipc_send(_path: Option<&Path>) -> bool {
    false
}

#[cfg(unix)]
fn ipc_serve(tx: iced::futures::channel::mpsc::UnboundedSender<BridgeEvent>) -> Option<IpcServer> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    let sock = socket_path();
    if let Some(parent) = sock.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::symlink_metadata(&sock).is_ok() {
        let _ = std::fs::remove_file(&sock);
    }
    let listener = UnixListener::bind(&sock).ok()?;
    let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
    let sock_path = sock.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut header = [0u8; 5];
            if stream.read_exact(&mut header).is_err() {
                continue;
            }
            let kind = header[0];
            let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
            if len > 1024 * 1024 {
                continue;
            }
            let mut buf = vec![0u8; len];
            if len > 0 && stream.read_exact(&mut buf).is_err() {
                continue;
            }
            let path = if kind == 1 {
                Some(PathBuf::from(OsString::from_vec(buf)))
            } else {
                None
            };
            let _ = tx.unbounded_send(BridgeEvent::IpcOpen(path));
        }
        let _ = std::fs::remove_file(sock_path);
    });
    Some(IpcServer { socket_path: sock })
}

#[cfg(not(unix))]
fn ipc_serve(_tx: iced::futures::channel::mpsc::UnboundedSender<BridgeEvent>) -> Option<IpcServer> {
    None
}

pub enum IpcStart {
    Forwarded,
    Server(IpcServer),
    Disabled,
}

pub fn ipc_start(
    tx: iced::futures::channel::mpsc::UnboundedSender<BridgeEvent>,
    forward_path: Option<&Path>,
) -> IpcStart {
    if ipc_send(forward_path) {
        return IpcStart::Forwarded;
    }
    match ipc_serve(tx) {
        Some(server) => IpcStart::Server(server),
        None => {
            // A second instance may have bound the socket between our connect
            // attempt and bind attempt; try forwarding once more.
            if ipc_send(forward_path) {
                IpcStart::Forwarded
            } else {
                IpcStart::Disabled
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::channel::mpsc::UnboundedReceiver;
    use std::time::Instant;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let unique = format!(
                "md-vault-watch-test-{}-{}-{}",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::Relaxed),
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn next_hint(
        rx: &mut UnboundedReceiver<BridgeEvent>,
        wait: Duration,
    ) -> Option<Vec<PathBuf>> {
        let deadline = Instant::now() + wait;
        loop {
            match rx.try_recv() {
                Ok(BridgeEvent::WatcherHint { paths, .. }) => return Some(paths),
                Ok(BridgeEvent::IpcOpen(_)) => {}
                Err(_) if Instant::now() >= deadline => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    #[test]
    fn watcher_ignores_reads_but_reports_content_edits() {
        let temp = TempDir::new();
        let note = temp.0.join("note.md");
        let probe = temp.0.join("probe.md");
        std::fs::write(&note, b"# One\n").unwrap();

        let (tx, mut rx) = iced::futures::channel::mpsc::unbounded();
        let stop = spawn_watcher(temp.0.clone(), 7, tx);

        // Confirm the platform watcher is active before testing reads.
        let start_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            std::fs::write(&probe, b"probe").unwrap();
            if next_hint(&mut rx, Duration::from_millis(250)).is_some() {
                break;
            }
            assert!(
                Instant::now() < start_deadline,
                "filesystem watcher did not start"
            );
        }
        std::thread::sleep(Duration::from_millis(250));
        while rx.try_recv().is_ok() {}

        // Listing and reading the vault are not edits.
        for _ in 0..5 {
            for entry in std::fs::read_dir(&temp.0).unwrap() {
                let _ = entry.unwrap().file_name();
            }
            let _ = std::fs::read(&note).unwrap();
            let _ = std::fs::metadata(&note).unwrap();
        }
        assert!(
            next_hint(&mut rx, Duration::from_millis(250)).is_none(),
            "reading vault files emitted a watcher hint"
        );

        // Real content changes must still reach the core.
        std::fs::write(&note, b"# Two, edited outside the app\n").unwrap();
        let paths = next_hint(&mut rx, Duration::from_secs(2))
            .expect("watcher did not report an external content edit");
        assert!(
            paths.iter().any(|path| path.ends_with("note.md")),
            "unexpected watcher paths: {paths:?}"
        );

        stop.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
    }
}
