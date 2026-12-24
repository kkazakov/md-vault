//! Application core update logic: all navigation, editing and saving policy.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crux_core::macros::effect;
use crux_core::{App, Command};
use document::classify::{
    DocumentKind, validate_new_folder_name, validate_new_note_name,
};
use document::links::{
    LinkKind, classify_link_destination, resolve_local_relative, vault_relative_dir,
    wiki_target_path,
};
use document::markdown::{
    EditTransaction, InlineFormat, MarkdownDocument, Ops, SourceSelection,
};

use crate::model::*;
use crate::types::*;
use crate::view::build_view;

#[effect]
pub enum Effect {
    Shell(ShellOp),
}

#[derive(Default)]
pub struct AppCore;

impl App for AppCore {
    type Event = Event;
    type Model = Model;
    type ViewModel = ViewModel;
    type Effect = Effect;

    fn update(&self, event: Event, model: &mut Model) -> Command<Effect, Event> {
        let ops = reduce(model, event);
        commands(ops)
    }

    fn view(&self, model: &Model) -> ViewModel {
        build_view(model)
    }
}

fn commands(ops: Vec<ShellOp>) -> Command<Effect, Event> {
    let mut cmds: Vec<Command<Effect, Event>> = ops
        .into_iter()
        .map(|op| Command::request_from_shell(op).then_send(Event::Shell))
        .collect();
    match cmds.len() {
        0 => Command::done(),
        1 => cmds.pop().expect("one command"),
        _ => Command::all(cmds),
    }
}

pub fn reduce(model: &mut Model, event: Event) -> Vec<ShellOp> {
    let mut ops = Vec::new();
    match event {
        Event::User(user) => handle_user(model, user, &mut ops),
        Event::Shell(result) => handle_shell(model, result, &mut ops),
    }
    ops
}

// ---------------------------------------------------------------------------
// User events
// ---------------------------------------------------------------------------

fn handle_user(model: &mut Model, event: UserEvent, ops: &mut Vec<ShellOp>) {
    match event {
        UserEvent::Started { initial_file } => {
            model.initial_file = initial_file;
            model.config_loaded = false;
            ops.push(ShellOp::LoadConfig);
        }
        UserEvent::DismissNotice => {
            model.notice = None;
        }
        UserEvent::OpenFolder => {
            if model.modal.is_some() {
                return;
            }
            ops.push(ShellOp::PickFolder);
        }
        UserEvent::OpenRecent(path) => {
            if model.modal.is_some() {
                return;
            }
            model.recent_errors.remove(&path);
            let token = model.next_token();
            model.pending_vault = Some(PendingVault {
                token,
                source: VaultRequestSource::Recent(path.clone()),
            });
            ops.push(ShellOp::InspectVault { token, path });
        }
        UserEvent::RemoveRecent(path) => {
            model.remove_recent(&path);
            push_save_config(model, ops);
        }
        UserEvent::NewNoteDialog => {
            if model.modal.is_some() {
                return;
            }
            let Some(vault) = model.vault.as_ref() else {
                return;
            };
            let dir = vault.target_dir();
            model.modal = Some(Modal::NewNote {
                dir,
                name: String::new(),
                error: None,
            });
        }
        UserEvent::NewFolderDialog => {
            if model.modal.is_some() {
                return;
            }
            let Some(vault) = model.vault.as_ref() else {
                return;
            };
            let dir = vault.target_dir();
            model.modal = Some(Modal::NewFolder {
                dir,
                name: String::new(),
                error: None,
            });
        }
        UserEvent::ModalInput(value) => match model.modal.as_mut() {
            Some(Modal::NewNote { name, error, .. })
            | Some(Modal::NewFolder { name, error, .. })
            | Some(Modal::SaveCopy { name, error, .. }) => {
                *name = value;
                *error = None;
            }
            _ => {}
        },
        UserEvent::NewNoteSubmit => submit_new_note(model, ops),
        UserEvent::NewFolderSubmit => submit_new_folder(model, ops),
        UserEvent::ModalCancel => cancel_modal(model),
        UserEvent::UnsavedChoice(choice) => handle_unsaved_choice(model, choice, ops),
        UserEvent::ConflictChoice(choice) => handle_conflict_choice(model, choice),
        UserEvent::ReloadConfirm(confirm) => handle_reload_confirm(model, confirm, ops),
        UserEvent::SaveErrorChoice(choice) => handle_save_error_choice(model, choice, ops),
        UserEvent::SaveCopySubmit => submit_save_copy(model, ops),
        UserEvent::WikiCreateConfirm => confirm_wiki_create(model, ops),
        UserEvent::WikiChoose(index) => choose_wiki(model, index, ops),
        UserEvent::ToggleEdit => toggle_edit(model, ops),
        UserEvent::SetViewMode(mode) => set_view_mode(model, mode),
        UserEvent::EditorInput { doc_key, input } => {
            handle_editor_input(model, doc_key, input, ops)
        }
        UserEvent::ToolbarFormat(kind) => {
            if let Some(doc_key) = active_markdown_key(model) {
                handle_toggle_format(model, doc_key, kind, ops);
            }
        }
        UserEvent::ToolbarLink => open_link_prompt(model),
        UserEvent::ToolbarUndo => {
            if let Some(doc_key) = active_markdown_key(model) {
                handle_editor_input(model, doc_key, EditorInput::Undo, ops);
            }
        }
        UserEvent::ToolbarRedo => {
            if let Some(doc_key) = active_markdown_key(model) {
                handle_editor_input(model, doc_key, EditorInput::Redo, ops);
            }
        }
        UserEvent::ToolbarSave => manual_save(model, ops),
        UserEvent::LinkPromptChanged(value) => {
            if let Some(m) = model.markdown_doc_mut() {
                if m.editing && m.link_prompt.is_some() {
                    m.link_prompt = Some(value);
                }
            }
        }
        UserEvent::LinkPromptSubmit => submit_link_prompt(model, ops),
        UserEvent::LinkPromptCancel => {
            if let Some(m) = model.markdown_doc_mut() {
                m.link_prompt = None;
            }
        }
        UserEvent::LinkClicked {
            doc_key,
            dest,
            wiki,
        } => handle_link_clicked(model, doc_key, &dest, wiki, ops),
        UserEvent::SetAutosave(value) => set_autosave(model, value, ops),
        UserEvent::SetNoteWidth(mode) => {
            if model.note_width != mode {
                model.note_width = mode;
                push_save_config(model, ops);
            }
        }
        UserEvent::SetThemePreference(theme) => {
            if model.theme != theme {
                model.theme = theme;
                push_save_config(model, ops);
            }
        }
        UserEvent::SplitterChanged(width) => {
            let width = sanitize_splitter(width);
            if (model.splitter - width).abs() > f32::EPSILON {
                model.splitter = width;
                push_save_config(model, ops);
            }
        }
        UserEvent::SplitterNudge(delta) => {
            let width = sanitize_splitter(model.splitter + delta);
            if (model.splitter - width).abs() > f32::EPSILON {
                model.splitter = width;
                push_save_config(model, ops);
            }
        }
        UserEvent::TreeRowClicked(path) => handle_tree_clicked(model, path, ops),
        UserEvent::TreeKey(key) => handle_tree_key(model, key, ops),
        UserEvent::RequestQuit => {
            if model.vault.is_none() && model.doc.is_none() {
                model.modal = None;
                ops.push(ShellOp::Quit);
            } else {
                begin_leave(model, Intent::Quit, ops);
            }
        }
        UserEvent::WindowFocused => {
            emit_active_disk_check(model, ops);
        }
        UserEvent::WatcherHint { vault_gen, paths } => {
            handle_watcher_hint(model, vault_gen, paths, ops);
        }
        UserEvent::OsOpenFile { path } => {
            handle_os_open_file(model, path, ops);
        }
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

fn sanitize_splitter(width: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 {
        DEFAULT_SPLITTER
    } else {
        width.clamp(SPLITTER_MIN, SPLITTER_MAX)
    }
}

fn push_save_config(model: &Model, ops: &mut Vec<ShellOp>) {
    let config = ConfigFile {
        autosave: model.autosave,
        note_width: model.note_width,
        theme: model.theme,
        splitter_width: model.splitter,
        recents: model.recents.iter().map(|p| StoredPath::from_path(p)).collect(),
    };
    ops.push(ShellOp::SaveConfig { config });
}

fn apply_config(model: &mut Model, config: Option<ConfigFile>) {
    let config = config.unwrap_or_default();
    model.autosave = config.autosave;
    model.note_width = config.note_width;
    model.theme = config.theme;
    model.splitter = sanitize_splitter(config.splitter_width);
    let mut recents: Vec<PathBuf> = Vec::new();
    for stored in config.recents {
        if let Some(path) = stored.to_path() {
            if !recents.contains(&path) {
                recents.push(path);
            }
            if recents.len() >= RECENTS_LIMIT {
                break;
            }
        }
    }
    model.recents = recents;
    model.recent_errors.clear();
}

fn set_autosave(model: &mut Model, value: bool, ops: &mut Vec<ShellOp>) {
    if model.autosave == value {
        return;
    }
    model.autosave = value;
    push_save_config(model, ops);
    let editing = model
        .markdown_doc()
        .map(|m| m.editing)
        .unwrap_or(false);
    if !editing {
        return;
    }
    if let Some(m) = model.markdown_doc_mut() {
        m.timer_seq += 1;
        if !value {
            return;
        }
        if m.is_dirty()
            && m.conflict.is_none()
            && m.save_error.is_none()
            && m.save_in_flight.is_none()
        {
            // Model's autosave flag is already true at this point.
            ops.push(ShellOp::ScheduleSaveTimer {
                doc_key: m.doc_key,
                revision: m.document.revision(),
                token: m.timer_seq,
                delay_ms: AUTOSAVE_DELAY_MS,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Vaults and recents
// ---------------------------------------------------------------------------

fn handle_os_open_file(model: &mut Model, path: PathBuf, ops: &mut Vec<ShellOp>) {
    if document::classify::classify_path(&path).is_none() {
        model.set_notice("MD Vault opens Markdown (.md) and HTML (.html, .htm) files only.");
        return;
    }
    let token = model.next_token();
    model.pending_file_inspect = Some(PendingFileInspect { token });
    ops.push(ShellOp::InspectOpenFile { token, path });
}

fn handle_tree_clicked(model: &mut Model, path: PathBuf, ops: &mut Vec<ShellOp>) {
    enum Action {
        Folder,
        File,
    }
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    if !path.starts_with(&vault.root) {
        return;
    }
    let action = if vault.is_folder(&path) {
        Some(Action::Folder)
    } else {
        vault.dirs.values().find_map(|state| {
            state
                .children
                .as_ref()
                .and_then(|children| children.iter().find(|e| e.path == path))
                .map(|entry| match entry.kind {
                    EntryKind::Folder => Action::Folder,
                    _ => Action::File,
                })
        })
    };
    let Some(action) = action else {
        return;
    };
    match action {
        Action::Folder => {
            if let Some(vault) = model.vault.as_mut() {
                vault.selected = Some(path.clone());
                vault.toggle_dir(&path, ops);
            }
        }
        Action::File => {
            if let Some(vault) = model.vault.as_mut() {
                vault.selected = Some(path.clone());
            }
            request_open_doc(model, path, false, ops);
        }
    }
}

fn handle_tree_key(model: &mut Model, key: TreeKey, ops: &mut Vec<ShellOp>) {
    enum KeyAction {
        Select(PathBuf),
        ToggleFolder(PathBuf),
        OpenFile(PathBuf),
        Collapse(PathBuf),
    }
    let action = (|| -> Option<KeyAction> {
        let vault = model.vault.as_ref()?;
        let rows = vault.selectable_rows();
        if rows.is_empty() {
            return None;
        }
        let current_idx = vault
            .selected
            .as_ref()
            .and_then(|sel| rows.iter().position(|p| p == sel));
        let folder = |path: &Path| vault.is_folder(path);
        match key {
            TreeKey::Down => {
                let idx = match current_idx {
                    Some(i) => (i + 1).min(rows.len() - 1),
                    None => 0,
                };
                Some(KeyAction::Select(rows[idx].clone()))
            }
            TreeKey::Up => {
                let idx = match current_idx {
                    Some(i) => i.saturating_sub(1),
                    None => rows.len() - 1,
                };
                Some(KeyAction::Select(rows[idx].clone()))
            }
            TreeKey::Home => Some(KeyAction::Select(rows[0].clone())),
            TreeKey::End => Some(KeyAction::Select(rows[rows.len() - 1].clone())),
            TreeKey::Enter | TreeKey::Space => {
                let idx = current_idx?;
                let path = rows[idx].clone();
                if folder(&path) {
                    Some(KeyAction::ToggleFolder(path))
                } else {
                    Some(KeyAction::OpenFile(path))
                }
            }
            TreeKey::Left => {
                let idx = current_idx?;
                let path = rows[idx].clone();
                if folder(&path) && vault.expanded.contains(&path) && path != vault.root {
                    Some(KeyAction::Collapse(path))
                } else {
                    let parent = path.parent()?;
                    if parent != vault.root && rows.iter().any(|p| p == parent) {
                        Some(KeyAction::Select(parent.to_path_buf()))
                    } else {
                        None
                    }
                }
            }
            TreeKey::Right => {
                let idx = current_idx?;
                let path = rows[idx].clone();
                if folder(&path) {
                    if !vault.expanded.contains(&path) {
                        Some(KeyAction::ToggleFolder(path))
                    } else if idx + 1 < rows.len() {
                        let next = rows[idx + 1].clone();
                        // Only descend into an actual child row.
                        let flat = vault.flatten();
                        let current_depth = flat
                            .iter()
                            .find(|r| r.path == path)
                            .map(|r| r.depth)
                            .unwrap_or(0);
                        let next_depth = flat
                            .iter()
                            .find(|r| r.path == next)
                            .map(|r| r.depth)
                            .unwrap_or(0);
                        if next_depth > current_depth {
                            Some(KeyAction::Select(next))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        }
    })();
    let Some(action) = action else {
        return;
    };
    match action {
        KeyAction::Select(path) => {
            if let Some(vault) = model.vault.as_mut() {
                vault.selected = Some(path);
            }
        }
        KeyAction::ToggleFolder(path) => {
            if let Some(vault) = model.vault.as_mut() {
                vault.selected = Some(path.clone());
                vault.toggle_dir(&path, ops);
            }
        }
        KeyAction::Collapse(path) => {
            if let Some(vault) = model.vault.as_mut() {
                vault.expanded.remove(&path);
                vault.selected = Some(path);
            }
        }
        KeyAction::OpenFile(path) => {
            if let Some(vault) = model.vault.as_mut() {
                vault.selected = Some(path.clone());
            }
            request_open_doc(model, path, false, ops);
        }
    }
}

fn open_vault_now(
    model: &mut Model,
    info: VaultInfo,
    open_file: Option<PathBuf>,
    ops: &mut Vec<ShellOp>,
) {
    let generation = model.vault.as_ref().map(|v| v.generation).unwrap_or(0) + 1;
    let vault = Vault::new(&info, generation);
    let root = vault.root.clone();
    model.vault = Some(vault);
    model.doc = None;
    model.modal = None;
    model.pending_leave = None;
    model.pending_open = None;
    model.pending_wiki = None;
    model.pending_copy = None;
    model.pending_create = None;
    model.notice = None;
    model.remember_recent(&root);
    push_save_config(model, ops);
    ops.push(ShellOp::ListDir {
        vault_gen: generation,
        root: root.clone(),
        dir: root.clone(),
        refresh: false,
    });
    ops.push(ShellOp::WatchVault {
        vault_gen: generation,
        root: root.clone(),
    });
    if let Some(file) = open_file {
        if file.starts_with(&root) && file != root && document::classify::classify_path(&file).is_some() {
            start_load_doc(model, file, false, ops);
        } else {
            model.set_notice("The requested file is not inside its vault folder.");
        }
    }
}

fn handle_watcher_hint(
    model: &mut Model,
    vault_gen: u64,
    paths: Vec<PathBuf>,
    ops: &mut Vec<ShellOp>,
) {
    let Some(vault) = model.vault.as_mut() else {
        return;
    };
    if vault.generation != vault_gen {
        return;
    }
    let root = vault.root.clone();
    let mut dirs_to_refresh: Vec<PathBuf> = Vec::new();
    for path in &paths {
        if !path.starts_with(&root) {
            continue;
        }
        if path == &root {
            if vault.dirs.get(&root).and_then(|s| s.children.as_ref()).is_some() {
                dirs_to_refresh.push(root.clone());
            }
            continue;
        }
        if let Some(parent) = path.parent() {
            if parent.starts_with(&root)
                && vault
                    .dirs
                    .get(parent)
                    .and_then(|s| s.children.as_ref())
                    .is_some()
                && !dirs_to_refresh.iter().any(|d| d == parent)
            {
                dirs_to_refresh.push(parent.to_path_buf());
            }
        }
        if vault.dirs.contains_key(path)
            && vault
                .dirs
                .get(path)
                .and_then(|s| s.children.as_ref())
                .is_some()
            && !dirs_to_refresh.iter().any(|d| d == path)
        {
            dirs_to_refresh.push(path.clone());
        }
    }
    for dir in dirs_to_refresh {
        vault.request_dir_refresh(&dir, ops);
    }
    let active = model.doc.as_ref().map(|doc| match doc {
        Doc::Markdown(m) => (
            m.doc_key,
            m.path.clone(),
            m.vault_gen,
            DocumentKind::Markdown,
            m.save_in_flight.is_some(),
        ),
        Doc::Html(h) => (
            h.doc_key,
            h.path.clone(),
            h.vault_gen,
            DocumentKind::Html,
            false,
        ),
    });
    if let Some((doc_key, doc_path, doc_gen, kind, saving)) = active {
        if doc_gen == vault_gen && !saving {
            let parent = doc_path.parent();
            let relevant = paths.iter().any(|p| {
                p == &doc_path
                    || Some(p.as_path()) == parent
                    || doc_path.starts_with(p)
                    || p.parent() == parent
            });
            if relevant {
                let root = model
                    .vault
                    .as_ref()
                    .map(|v| v.root.clone())
                    .unwrap_or_default();
                ops.push(ShellOp::CheckDisk {
                    doc_key,
                    vault_gen,
                    root,
                    path: doc_path,
                    kind,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Opening documents
// ---------------------------------------------------------------------------

fn active_markdown_key(model: &Model) -> Option<u64> {
    model.markdown_doc().map(|m| m.doc_key)
}

fn request_open_doc(model: &mut Model, path: PathBuf, created: bool, ops: &mut Vec<ShellOp>) {
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    if !path.starts_with(&vault.root) || path == vault.root {
        model.set_notice("That file is outside the open vault.");
        return;
    }
    if document::classify::classify_path(&path).is_none() {
        model.set_notice("Only .md, .html and .htm files can be opened.");
        return;
    }
    begin_leave(model, Intent::OpenDoc { path, created }, ops);
}

fn start_load_doc(model: &mut Model, path: PathBuf, created: bool, ops: &mut Vec<ShellOp>) {
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    let Some(kind) = document::classify::classify_path(&path) else {
        model.set_notice("Only .md, .html and .htm files can be opened.");
        return;
    };
    let vault_gen = vault.generation;
    let root = vault.root.clone();
    let token = model.next_token();
    model.pending_open = Some(PendingOpen {
        token,
        vault_gen,
        path: path.clone(),
        created,
    });
    ops.push(ShellOp::LoadDocument {
        token,
        vault_gen,
        root,
        path,
        kind,
    });
}

fn handle_document_loaded(
    model: &mut Model,
    token: u64,
    vault_gen: u64,
    path: PathBuf,
    _kind: DocumentKind,
    result: Result<LoadedFile, String>,
    ops: &mut Vec<ShellOp>,
) {
    let Some(pending) = model.pending_open.as_ref() else {
        return;
    };
    if pending.token != token
        || pending.vault_gen != vault_gen
        || pending.path != path
        || model.vault_gen() != vault_gen
    {
        return;
    }
    let pending = model.pending_open.take().expect("checked");
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    let root = vault.root.clone();
    let generation = vault.generation;
    match result {
        Err(message) => {
            model.set_notice(format!("Could not open “{}”: {message}", display_name(&path)));
        }
        Ok(file) => {
            match document::classify::classify_path(&path) {
                Some(DocumentKind::Markdown) => {
                    let doc = match MarkdownDocument::from_bytes(&file.bytes) {
                        Ok(doc) => doc,
                        Err(err) => {
                            model.set_notice(format!(
                                "Could not open “{}”: {err}",
                                display_name(&path)
                            ));
                            return;
                        }
                    };
                    let doc_key = model.next_doc_key();
                    let snapshot = doc.snapshot();
                    let saved_revision = snapshot.revision;
                    let base_dir = base_dir_for(&root, &path);
                    let base_label = base_dir_label(&root, &base_dir);
                    let image_sources = collect_markdown_images(doc.parsed());
                    let out_of_vault = !base_dir.starts_with(&root);
                    if out_of_vault {
                        model.set_notice("That file is outside the open vault.");
                        return;
                    }
                    let state = MarkdownState {
                        doc_key,
                        vault_gen: generation,
                        path: path.clone(),
                        name: display_name(&path),
                        relative: relative_label(&root, &path),
                        base_dir,
                        base_dir_label: base_label,
                        snapshot,
                        saved_revision,
                        baseline_bytes: file.bytes,
                        disk_version: Some(file.version),
                        document: doc,
                        editing: false,
                        view_mode: ViewMode::Rich,
                        selection: (0, 0),
                        pending_format: None,
                        link_prompt: None,
                        timer_seq: 0,
                        save_in_flight: None,
                        save_again: false,
                        conflict: None,
                        save_error: None,
                        unavailable: None,
                        image_sources,
                    };
                    model.doc = Some(Doc::Markdown(state));
                    model.modal = None;
                    model.notice = None;
                    if let Some(vault) = model.vault.as_mut() {
                        vault.reveal_path(&path, ops);
                    }
                    if pending.created {
                        model.focus_edit_seq += 1;
                    }
                }
                Some(DocumentKind::Html) => {
                    let Some(page) = file.html else {
                        model.set_notice(format!(
                            "Could not display “{}”: the page could not be parsed.",
                            display_name(&path)
                        ));
                        return;
                    };
                    let doc_key = model.next_doc_key();
                    let base_dir = base_dir_for(&root, &path);
                    let base_label = base_dir_label(&root, &base_dir);
                    let image_sources = page.images.clone();
                    let state = HtmlState {
                        doc_key,
                        vault_gen: generation,
                        path: path.clone(),
                        name: display_name(&path),
                        relative: relative_label(&root, &path),
                        base_dir,
                        base_dir_label: base_label,
                        page: Arc::new(page),
                        bytes: file.bytes,
                        disk_version: Some(file.version),
                        revision: 0,
                        unavailable: None,
                        image_sources,
                    };
                    model.doc = Some(Doc::Html(state));
                    model.modal = None;
                    model.notice = None;
                    if let Some(vault) = model.vault.as_mut() {
                        vault.reveal_path(&path, ops);
                    }
                }
                None => {
                    model.set_notice("Only .md, .html and .htm files can be opened.");
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Saving and conflicts
// ---------------------------------------------------------------------------

fn manual_save(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(m) = model.markdown_doc() else {
        return;
    };
    if !m.editing || m.unavailable.is_some() {
        return;
    }
    if m.conflict.is_some() {
        show_conflict_modal(model);
        return;
    }
    if m.save_in_flight.is_some() {
        if let Some(m) = model.markdown_doc_mut() {
            m.save_again = true;
        }
        return;
    }
    if m.is_dirty() {
        model.modal = None;
        start_save(model, ops);
    }
}

fn start_save(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    let root = vault.root.clone();
    let vault_gen = vault.generation;
    let Some(m) = model.markdown_doc() else {
        return;
    };
    if m.unavailable.is_some() {
        return;
    }
    if m.conflict.is_some() {
        show_conflict_modal(model);
        return;
    }
    if m.save_in_flight.is_some() {
        if let Some(m) = model.markdown_doc_mut() {
            m.save_again = true;
        }
        return;
    }
    if !m.is_dirty() {
        if let Some(intent) = model.pending_leave.take() {
            execute_intent(model, intent, ops);
        }
        return;
    }
    let bytes = m.document.to_bytes();
    let revision = m.document.revision();
    let expected = FileFingerprint::of(&m.baseline_bytes);
    let doc_key = m.doc_key;
    let path = m.path.clone();
    let token = model.next_token();
    if let Some(m) = model.markdown_doc_mut() {
        m.timer_seq += 1;
        m.save_again = false;
        m.save_error = None;
        m.link_prompt = None;
        m.save_in_flight = Some(SaveInFlight {
            token,
            revision,
            bytes: bytes.clone(),
        });
    }
    ops.push(ShellOp::AtomicSave {
        token,
        doc_key,
        revision,
        vault_gen,
        root,
        path,
        bytes,
        expected,
    });
}

enum PostSave {
    None,
    Continue,
    Schedule,
    Leave,
    ConflictModal,
    ErrorModal,
}

fn handle_save_finished(
    model: &mut Model,
    token: u64,
    doc_key: u64,
    revision: u64,
    path: PathBuf,
    outcome: SaveOutcome,
    ops: &mut Vec<ShellOp>,
) {
    let has_pending = model.pending_leave.is_some();
    let autosave = model.autosave;
    #[allow(unused_assignments)]
    let mut post = PostSave::None;
    {
        let Some(m) = model.markdown_doc_mut() else {
            return;
        };
        if m.doc_key != doc_key || m.path != path {
            return;
        }
        let matches = m
            .save_in_flight
            .as_ref()
            .is_some_and(|f| f.token == token && f.revision == revision);
        if !matches {
            return;
        }
        let in_flight = m.save_in_flight.take().expect("checked");
        match outcome {
            SaveOutcome::Saved { version, .. } => {
                m.baseline_bytes = in_flight.bytes;
                m.saved_revision = revision;
                m.disk_version = Some(version);
                m.save_error = None;
                m.conflict = None;
                if m.is_dirty() {
                    if has_pending || m.save_again {
                        post = PostSave::Continue;
                    } else {
                        post = PostSave::Schedule;
                    }
                } else {
                    m.save_again = false;
                    post = if has_pending {
                        PostSave::Leave
                    } else {
                        PostSave::None
                    };
                }
            }
            SaveOutcome::Conflict { disk } => {
                m.conflict = Some(disk);
                m.save_again = false;
                m.save_error = None;
                m.timer_seq += 1;
                post = PostSave::ConflictModal;
            }
            SaveOutcome::Failed(message) => {
                m.save_error = Some(message);
                m.save_again = false;
                m.timer_seq += 1;
                post = PostSave::ErrorModal;
            }
        }
    }
    match post {
        PostSave::None => {}
        PostSave::Continue => start_save(model, ops),
        PostSave::Schedule => {
            if let Some(m) = model.markdown_doc_mut() {
                m.save_again = false;
                if autosave
                    && m.editing
                    && m.conflict.is_none()
                    && m.save_error.is_none()
                    && m.save_in_flight.is_none()
                    && m.is_dirty()
                {
                    m.timer_seq += 1;
                    ops.push(ShellOp::ScheduleSaveTimer {
                        doc_key: m.doc_key,
                        revision: m.document.revision(),
                        token: m.timer_seq,
                        delay_ms: AUTOSAVE_DELAY_MS,
                    });
                }
            }
        }
        PostSave::Leave => {
            if let Some(intent) = model.pending_leave.take() {
                execute_intent(model, intent, ops);
            }
        }
        PostSave::ConflictModal => show_conflict_modal(model),
        PostSave::ErrorModal => {
            let message = model
                .markdown_doc()
                .and_then(|m| m.save_error.clone())
                .unwrap_or_else(|| "The note could not be saved.".to_owned());
            model.modal = Some(Modal::SaveError { message });
        }
    }
}

fn conflict_message(model: &Model) -> Option<(String, bool)> {
    let m = model.markdown_doc()?;
    let disk = m.conflict.as_ref()?;
    let name = m.name.clone();
    let (message, deleted) = match disk {
        ConflictDisk::Modified { .. } => (
            format!(
                "“{name}” changed on disk since it was opened. Your unsaved draft is still here and will not be written over the disk version."
            ),
            false,
        ),
        ConflictDisk::Deleted => (
            format!(
                "“{name}” was deleted from disk. MD Vault will not recreate it automatically."
            ),
            true,
        ),
    };
    Some((message, deleted))
}

fn show_conflict_modal(model: &mut Model) {
    if let Some((message, deleted)) = conflict_message(model) {
        model.modal = Some(Modal::Conflict { message, deleted });
    }
}

fn handle_unsaved_choice(model: &mut Model, choice: UnsavedChoice, ops: &mut Vec<ShellOp>) {
    match choice {
        UnsavedChoice::Save => {
            model.modal = None;
            if model
                .markdown_doc()
                .is_some_and(|m| m.is_dirty() && m.conflict.is_none())
            {
                if model
                    .markdown_doc()
                    .is_some_and(|m| m.save_in_flight.is_some())
                {
                    if let Some(m) = model.markdown_doc_mut() {
                        m.save_again = true;
                    }
                } else {
                    start_save(model, ops);
                }
            } else if let Some(intent) = model.pending_leave.take() {
                execute_intent(model, intent, ops);
            }
        }
        UnsavedChoice::Discard => {
            let restored = discard_draft(model);
            match restored {
                Ok(()) => {
                    model.modal = None;
                    if let Some(intent) = model.pending_leave.take() {
                        execute_intent(model, intent, ops);
                    }
                }
                Err(message) => {
                    model.modal = Some(Modal::Unsaved {
                        error: Some(message),
                    });
                }
            }
        }
        UnsavedChoice::Cancel => {
            model.modal = None;
            model.pending_leave = None;
        }
    }
}

fn discard_draft(model: &mut Model) -> Result<(), String> {
    let Some(m) = model.markdown_doc_mut() else {
        return Ok(());
    };
    let doc = MarkdownDocument::from_bytes(&m.baseline_bytes).map_err(|e| e.to_string())?;
    m.saved_revision = doc.revision();
    m.snapshot = doc.snapshot();
    m.document = doc;
    m.pending_format = None;
    m.link_prompt = None;
    m.save_again = false;
    m.conflict = None;
    m.save_error = None;
    m.timer_seq += 1;
    m.clamp_selection();
    m.image_sources = collect_markdown_images(m.document.parsed());
    Ok(())
}

fn handle_conflict_choice(model: &mut Model, choice: ConflictChoice) {
    match choice {
        ConflictChoice::SaveCopy => {
            let Some(m) = model.markdown_doc() else {
                return;
            };
            let dir = m.base_dir.clone();
            let stem = m
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "note".to_owned());
            let suggested = format!("{stem}-copy.md");
            model.modal = Some(Modal::SaveCopy {
                dir,
                name: suggested,
                error: None,
            });
        }
        ConflictChoice::ReloadDisk => {
            let deleted = model
                .markdown_doc()
                .and_then(|m| m.conflict.as_ref())
                .is_some_and(|d| matches!(d, ConflictDisk::Deleted));
            if !deleted {
                model.modal = Some(Modal::ReloadConfirm);
            }
        }
        ConflictChoice::KeepEditing => {
            model.modal = None;
            model.pending_leave = None;
        }
    }
}

fn handle_reload_confirm(model: &mut Model, confirm: bool, ops: &mut Vec<ShellOp>) {
    if !confirm {
        show_conflict_modal(model);
        return;
    }
    let Some(m) = model.markdown_doc() else {
        model.modal = None;
        return;
    };
    let disk = m.conflict.clone();
    let Some(disk) = disk else {
        model.modal = None;
        return;
    };
    match disk {
        ConflictDisk::Deleted => {
            show_conflict_modal(model);
        }
        ConflictDisk::Modified { bytes, version } => {
            match MarkdownDocument::from_bytes(&bytes) {
                Ok(doc) => {
                    let doc_key = m.doc_key;
                    if let Some(m) = model.markdown_doc_mut() {
                        if m.doc_key != doc_key {
                            return;
                        }
                        m.saved_revision = doc.revision();
                        m.snapshot = doc.snapshot();
                        m.document = doc;
                        m.baseline_bytes = bytes;
                        m.disk_version = Some(version);
                        m.editing = false;
                        m.view_mode = ViewMode::Rich;
                        m.pending_format = None;
                        m.link_prompt = None;
                        m.selection = (0, 0);
                        m.conflict = None;
                        m.save_error = None;
                        m.save_again = false;
                        m.unavailable = None;
                        m.timer_seq += 1;
                        m.image_sources = collect_markdown_images(m.document.parsed());
                    }
                    model.modal = None;
                    if let Some(intent) = model.pending_leave.take() {
                        execute_intent(model, intent, ops);
                    }
                }
                Err(err) => {
                    model.set_notice(format!(
                        "The file on disk is not valid UTF-8 text: {err}"
                    ));
                    show_conflict_modal(model);
                }
            }
        }
    }
}

fn handle_save_error_choice(model: &mut Model, choice: SaveErrorChoice, ops: &mut Vec<ShellOp>) {
    match choice {
        SaveErrorChoice::Retry => {
            model.modal = None;
            if let Some(m) = model.markdown_doc_mut() {
                m.save_error = None;
            }
            start_save(model, ops);
        }
        SaveErrorChoice::SaveCopy => {
            let Some(m) = model.markdown_doc() else {
                return;
            };
            let dir = m.base_dir.clone();
            let stem = m
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "note".to_owned());
            let suggested = format!("{stem}-copy.md");
            model.modal = Some(Modal::SaveCopy {
                dir,
                name: suggested,
                error: None,
            });
        }
        SaveErrorChoice::Cancel => {
            model.modal = None;
            model.pending_leave = None;
            if let Some(m) = model.markdown_doc_mut() {
                m.save_error = None;
            }
        }
    }
}

fn submit_save_copy(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(Modal::SaveCopy { dir, name, .. }) = model.modal.clone() else {
        return;
    };
    let final_name = match validate_new_note_name(&name) {
        Ok(name) => name,
        Err(err) => {
            if let Some(Modal::SaveCopy { error, .. }) = model.modal.as_mut() {
                *error = Some(err.to_string());
            }
            return;
        }
    };
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    if !dir.starts_with(&vault.root) {
        if let Some(Modal::SaveCopy { error, .. }) = model.modal.as_mut() {
            *error = Some("Choose a folder inside the vault.".to_owned());
        }
        return;
    }
    let Some(m) = model.markdown_doc() else {
        return;
    };
    let bytes = m.document.to_bytes();
    let root = vault.root.clone();
    let token = model.next_token();
    model.modal = None;
    model.pending_copy = Some(PendingCopy {
        token,
        dir: dir.clone(),
        name: final_name.clone(),
        bytes: bytes.clone(),
    });
    ops.push(ShellOp::SaveCopy {
        token,
        root,
        dir,
        name: final_name,
        bytes,
    });
}

fn handle_copy_finished(
    model: &mut Model,
    token: u64,
    _dir: PathBuf,
    _name: String,
    outcome: CopyOutcome,
    ops: &mut Vec<ShellOp>,
) {
    let Some(pending) = model.pending_copy.as_ref() else {
        return;
    };
    if pending.token != token {
        return;
    }
    let pending = model.pending_copy.take().expect("checked");
    match outcome {
        CopyOutcome::Saved(info) => {
            let Some(vault) = model.vault.as_ref() else {
                return;
            };
            let root = vault.root.clone();
            let generation = vault.generation;
            let doc = match MarkdownDocument::from_bytes(&pending.bytes) {
                Ok(doc) => doc,
                Err(err) => {
                    model.modal = Some(Modal::SaveCopy {
                        dir: pending.dir,
                        name: pending.name,
                        error: Some(format!("The copy could not be opened: {err}")),
                    });
                    return;
                }
            };
            let doc_key = model.next_doc_key();
            let snapshot = doc.snapshot();
            let saved_revision = snapshot.revision;
            let base_dir = base_dir_for(&root, &info.path);
            let base_label = base_dir_label(&root, &base_dir);
            let image_sources = collect_markdown_images(doc.parsed());
            let state = MarkdownState {
                doc_key,
                vault_gen: generation,
                path: info.path.clone(),
                name: display_name(&info.path),
                relative: relative_label(&root, &info.path),
                base_dir,
                base_dir_label: base_label,
                snapshot,
                saved_revision,
                baseline_bytes: pending.bytes,
                disk_version: Some(info.version),
                document: doc,
                editing: false,
                view_mode: ViewMode::Rich,
                selection: (0, 0),
                pending_format: None,
                link_prompt: None,
                timer_seq: 0,
                save_in_flight: None,
                save_again: false,
                conflict: None,
                save_error: None,
                unavailable: None,
                image_sources,
            };
            model.doc = Some(Doc::Markdown(state));
            model.modal = None;
            if let Some(vault) = model.vault.as_mut() {
                if let Some(parent) = info.path.parent() {
                    vault.request_dir_refresh(parent, ops);
                }
                vault.reveal_path(&info.path, ops);
            }
            if let Some(intent) = model.pending_leave.take() {
                execute_intent(model, intent, ops);
            }
        }
        CopyOutcome::Exists => {
            if let Some(m) = model.markdown_doc() {
                if m.unavailable.is_none() {
                    model.modal = Some(Modal::SaveCopy {
                        dir: pending.dir,
                        name: pending.name,
                        error: Some("A file with that name already exists in this folder.".to_owned()),
                    });
                }
            }
        }
        CopyOutcome::Failed(message) => {
            if let Some(m) = model.markdown_doc() {
                if m.unavailable.is_none() {
                    model.modal = Some(Modal::SaveCopy {
                        dir: pending.dir,
                        name: pending.name,
                        error: Some(message),
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Leave intents and modal cancellation
// ---------------------------------------------------------------------------

fn begin_leave(model: &mut Model, intent: Intent, ops: &mut Vec<ShellOp>) {
    let state = model.markdown_doc().map(|m| {
        (
            m.editing,
            m.is_dirty(),
            m.conflict.is_some(),
            m.save_in_flight.is_some(),
            m.save_error.clone(),
            m.unavailable.is_some(),
        )
    });
    let Some((editing, dirty, has_conflict, saving, save_error, unavailable)) = state else {
        execute_intent(model, intent, ops);
        return;
    };
    if has_conflict {
        model.pending_leave = Some(intent);
        show_conflict_modal(model);
        return;
    }
    if !dirty {
        execute_intent(model, intent, ops);
        return;
    }
    if model.autosave {
        model.pending_leave = Some(intent);
        if saving {
            if let Some(m) = model.markdown_doc_mut() {
                m.save_again = true;
                m.timer_seq += 1;
            }
            return;
        }
        if let Some(message) = save_error {
            model.modal = Some(Modal::SaveError { message });
            return;
        }
        let _ = (editing, unavailable);
        start_save(model, ops);
    } else {
        model.pending_leave = Some(intent);
        if let Some(m) = model.markdown_doc_mut() {
            m.timer_seq += 1;
            m.link_prompt = None;
        }
        model.modal = Some(Modal::Unsaved { error: None });
    }
}

fn execute_intent(model: &mut Model, intent: Intent, ops: &mut Vec<ShellOp>) {
    match intent {
        Intent::ExitEdit => {
            if let Some(m) = model.markdown_doc_mut() {
                m.editing = false;
                m.view_mode = ViewMode::Rich;
                m.pending_format = None;
                m.link_prompt = None;
                m.timer_seq += 1;
                m.save_again = false;
            }
            model.modal = None;
            model.pending_leave = None;
        }
        Intent::OpenDoc { path, created } => {
            model.pending_leave = None;
            model.modal = None;
            start_load_doc(model, path, created, ops);
        }
        Intent::OpenVault { info, open_file } => {
            model.pending_leave = None;
            model.modal = None;
            open_vault_now(model, info, open_file, ops);
        }
        Intent::CreateNote { dir, name, origin } => {
            model.pending_leave = None;
            model.modal = None;
            start_create_note(model, dir, name, origin, ops);
        }
        Intent::Quit => {
            model.pending_leave = None;
            model.modal = None;
            ops.push(ShellOp::Quit);
        }
    }
}

fn cancel_modal(model: &mut Model) {
    let modal = model.modal.take();
    match modal {
        None => {}
        Some(Modal::Unsaved { .. }) => {
            model.pending_leave = None;
        }
        Some(Modal::SaveError { .. }) => {
            model.pending_leave = None;
            if let Some(m) = model.markdown_doc_mut() {
                m.save_error = None;
            }
        }
        Some(Modal::Conflict { .. }) => {
            // ModalCancel on the conflict dialog is "Keep Editing".
            model.pending_leave = None;
            model.modal = None;
        }
        Some(Modal::ReloadConfirm) => {
            show_conflict_modal(model);
        }
        Some(Modal::SaveCopy { .. }) => {
            if model.markdown_doc().is_some_and(|m| m.conflict.is_some()) {
                show_conflict_modal(model);
            } else if let Some(message) = model
                .markdown_doc()
                .and_then(|m| m.save_error.clone())
            {
                model.modal = Some(Modal::SaveError { message });
            } else {
                model.pending_leave = None;
                model.modal = None;
            }
        }
        Some(Modal::NewNote { .. })
        | Some(Modal::NewFolder { .. })
        | Some(Modal::WikiMissing { .. })
        | Some(Modal::WikiChoose { .. }) => {
            model.modal = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Creation
// ---------------------------------------------------------------------------

fn submit_new_note(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(Modal::NewNote { dir, name, .. }) = model.modal.clone() else {
        return;
    };
    match validate_new_note_name(&name) {
        Ok(final_name) => {
            model.modal = None;
            begin_leave(
                model,
                Intent::CreateNote {
                    dir,
                    name: final_name,
                    origin: CreateOrigin::NewNoteDialog,
                },
                ops,
            );
        }
        Err(err) => {
            if let Some(Modal::NewNote { error, .. }) = model.modal.as_mut() {
                *error = Some(err.to_string());
            }
        }
    }
}

fn submit_new_folder(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(Modal::NewFolder { dir, name, .. }) = model.modal.clone() else {
        return;
    };
    let final_name = match validate_new_folder_name(&name) {
        Ok(name) => name,
        Err(err) => {
            if let Some(Modal::NewFolder { error, .. }) = model.modal.as_mut() {
                *error = Some(err.to_string());
            }
            return;
        }
    };
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    if !dir.starts_with(&vault.root) {
        if let Some(Modal::NewFolder { error, .. }) = model.modal.as_mut() {
            *error = Some("Choose a folder inside the vault.".to_owned());
        }
        return;
    }
    let root = vault.root.clone();
    let vault_gen = vault.generation;
    let token = model.next_token();
    model.modal = None;
    model.pending_create = Some(PendingCreate {
        token,
        kind: CreateKind::Folder,
        dir: dir.clone(),
        name: final_name.clone(),
    });
    ops.push(ShellOp::CreateFolder {
        token,
        vault_gen,
        root,
        dir,
        name: final_name,
    });
}

fn start_create_note(
    model: &mut Model,
    dir: PathBuf,
    name: String,
    origin: CreateOrigin,
    ops: &mut Vec<ShellOp>,
) {
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    if !dir.starts_with(&vault.root) {
        model.set_notice("Choose a folder inside the vault.");
        return;
    }
    let root = vault.root.clone();
    let vault_gen = vault.generation;
    let token = model.next_token();
    model.pending_create = Some(PendingCreate {
        token,
        kind: CreateKind::Note { origin },
        dir: dir.clone(),
        name: name.clone(),
    });
    ops.push(ShellOp::CreateNote {
        token,
        vault_gen,
        root,
        dir,
        name,
    });
}

fn handle_note_created(
    model: &mut Model,
    token: u64,
    vault_gen: u64,
    dir: PathBuf,
    name: String,
    result: Result<PathBuf, CreateError>,
    ops: &mut Vec<ShellOp>,
) {
    let Some(pending) = model.pending_create.as_ref() else {
        return;
    };
    if pending.token != token || vault_gen != model.vault_gen() {
        return;
    }
    let pending = model.pending_create.take().expect("checked");
    let CreateKind::Note { origin } = pending.kind else {
        return;
    };
    match result {
        Ok(path) => {
            model.modal = None;
            if let Some(vault) = model.vault.as_mut() {
                if let Some(parent) = path.parent() {
                    vault.request_dir_refresh(parent, ops);
                }
                vault.reveal_path(&path, ops);
            }
            start_load_doc(model, path, true, ops);
        }
        Err(err) => {
            let message = match err {
                CreateError::Exists => {
                    format!("A file named “{name}” already exists in this folder.")
                }
                CreateError::Invalid(msg) => msg,
                CreateError::Failed(msg) => msg,
            };
            match origin {
                CreateOrigin::NewNoteDialog => {
                    model.modal = Some(Modal::NewNote {
                        dir,
                        name,
                        error: Some(message),
                    });
                }
                CreateOrigin::Wiki { target, proposed } => {
                    model.modal = Some(Modal::WikiMissing {
                        target,
                        proposed,
                        error: Some(message),
                    });
                }
            }
        }
    }
}

fn handle_folder_created(
    model: &mut Model,
    token: u64,
    vault_gen: u64,
    dir: PathBuf,
    name: String,
    result: Result<PathBuf, CreateError>,
    ops: &mut Vec<ShellOp>,
) {
    let Some(pending) = model.pending_create.as_ref() else {
        return;
    };
    if pending.token != token || vault_gen != model.vault_gen() {
        return;
    }
    let pending = model.pending_create.take().expect("checked");
    if !matches!(pending.kind, CreateKind::Folder) {
        return;
    }
    match result {
        Ok(path) => {
            model.modal = None;
            if let Some(vault) = model.vault.as_mut() {
                vault.request_dir_refresh(&dir, ops);
                vault.reveal_dir(&path, ops);
            }
        }
        Err(err) => {
            let message = match err {
                CreateError::Exists => {
                    format!("A folder named “{name}” already exists here.")
                }
                CreateError::Invalid(msg) => msg,
                CreateError::Failed(msg) => msg,
            };
            model.modal = Some(Modal::NewFolder {
                dir,
                name,
                error: Some(message),
            });
        }
    }
}

fn confirm_wiki_create(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(Modal::WikiMissing {
        target, proposed, ..
    }) = model.modal.clone()
    else {
        return;
    };
    let Some(parent) = proposed.parent().map(Path::to_path_buf) else {
        return;
    };
    let Some(name) = proposed
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
    else {
        return;
    };
    if document::classify::classify_path(&proposed) != Some(DocumentKind::Markdown) {
        if let Some(Modal::WikiMissing { error, .. }) = model.modal.as_mut() {
            *error = Some("Wiki links only create Markdown notes.".to_owned());
        }
        return;
    }
    model.modal = None;
    begin_leave(
        model,
        Intent::CreateNote {
            dir: parent,
            name,
            origin: CreateOrigin::Wiki { target, proposed },
        },
        ops,
    );
}

fn choose_wiki(model: &mut Model, index: usize, ops: &mut Vec<ShellOp>) {
    let Some(Modal::WikiChoose { candidates, .. }) = model.modal.clone() else {
        return;
    };
    let Some(path) = candidates.get(index).cloned() else {
        return;
    };
    model.modal = None;
    request_open_doc(model, path, false, ops);
}

// ---------------------------------------------------------------------------
// Editing state and editor input
// ---------------------------------------------------------------------------

fn toggle_edit(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(m) = model.markdown_doc() else {
        return;
    };
    if m.unavailable.is_some() {
        return;
    }
    if !m.editing {
        if let Some(m) = model.markdown_doc_mut() {
            m.editing = true;
            m.view_mode = ViewMode::Rich;
            m.pending_format = None;
            m.link_prompt = None;
            m.save_error = None;
        }
        model.modal = None;
    } else {
        begin_leave(model, Intent::ExitEdit, ops);
    }
}

fn set_view_mode(model: &mut Model, mode: ViewMode) {
    let Some(m) = model.markdown_doc_mut() else {
        return;
    };
    if !m.editing || m.unavailable.is_some() {
        return;
    }
    m.view_mode = mode;
    m.pending_format = None;
    m.link_prompt = None;
}

fn open_link_prompt(model: &mut Model) {
    let Some(m) = model.markdown_doc_mut() else {
        return;
    };
    if !m.editing || m.unavailable.is_some() || m.view_mode != ViewMode::Rich {
        return;
    }
    m.pending_format = None;
    if m.link_prompt.is_none() {
        m.link_prompt = Some(String::new());
    }
}

fn submit_link_prompt(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(m) = model.markdown_doc() else {
        return;
    };
    let doc_key = m.doc_key;
    let Some(raw) = m.link_prompt.clone() else {
        return;
    };
    let dest = raw.trim().to_owned();
    if dest.is_empty() {
        if let Some(m) = model.markdown_doc_mut() {
            m.link_prompt = None;
        }
        return;
    }
    if !m.editing || m.unavailable.is_some() || m.view_mode != ViewMode::Rich {
        return;
    }
    let ops_edit = Ops::new(m.document.source(), m.document.parsed());
    let len = m.document.source().len();
    let (a, b) = ordered_selection(m.selection, len);
    let tx = document::markdown::ops::rich_set_link(&ops_edit, a, b, &dest);
    if let Some(m) = model.markdown_doc_mut() {
        m.link_prompt = None;
    }
    if let Some(tx) = tx {
        apply_editor_tx(model, doc_key, tx, ops);
    }
}

fn ordered_selection(selection: SourceSelection, len: usize) -> (usize, usize) {
    let a = selection.0.min(len);
    let b = selection.1.min(len);
    (a.min(b), a.max(b))
}

fn apply_editor_tx(
    model: &mut Model,
    doc_key: u64,
    tx: EditTransaction,
    ops: &mut Vec<ShellOp>,
) {
    let after = tx.selection_after;
    let applied = {
        let Some(m) = model.markdown_doc_mut() else {
            return;
        };
        if !m.editing || m.doc_key != doc_key || m.unavailable.is_some() {
            return;
        }
        let before = m.selection;
        let prev_rev = m.document.revision();
        match m.document.apply_transaction(tx, before) {
            Ok(rev) => rev != prev_rev,
            Err(_) => false,
        }
    };
    if applied {
        after_content_change(model, doc_key, ops, after);
    }
}

fn after_content_change(
    model: &mut Model,
    doc_key: u64,
    ops: &mut Vec<ShellOp>,
    selection: Option<SourceSelection>,
) {
    let autosave = model.autosave;
    let Some(m) = model.markdown_doc_mut() else {
        return;
    };
    if m.doc_key != doc_key {
        return;
    }
    if let Some(sel) = selection {
        m.selection = sel;
    }
    m.snapshot = m.document.snapshot();
    m.clamp_selection();
    m.pending_format = None;
    m.link_prompt = None;
    m.image_sources = collect_markdown_images(m.document.parsed());
    m.save_error = None;
    m.timer_seq += 1;
    if autosave
        && m.editing
        && m.conflict.is_none()
        && m.save_in_flight.is_none()
        && m.is_dirty()
    {
        ops.push(ShellOp::ScheduleSaveTimer {
            doc_key: m.doc_key,
            revision: m.document.revision(),
            token: m.timer_seq,
            delay_ms: AUTOSAVE_DELAY_MS,
        });
    }
}

fn handle_editor_input(
    model: &mut Model,
    doc_key: u64,
    input: EditorInput,
    ops: &mut Vec<ShellOp>,
) {
    match input {
        EditorInput::Blur => {}
        EditorInput::SelectionChanged { anchor, head } => {
            let Some(m) = model.markdown_doc_mut() else {
                return;
            };
            if m.doc_key != doc_key {
                return;
            }
            let len = m.document.source().len();
            m.selection = (anchor.min(len), head.min(len));
            if m.editing {
                m.pending_format = None;
            }
        }
        EditorInput::Edit(tx) => {
            let allowed = model
                .markdown_doc()
                .is_some_and(|m| m.doc_key == doc_key && m.editing && m.unavailable.is_none());
            if !allowed {
                return;
            }
            apply_editor_tx(model, doc_key, tx, ops);
        }
        EditorInput::Undo => {
            let result = {
                let Some(m) = model.markdown_doc_mut() else {
                    return;
                };
                if m.doc_key != doc_key || !m.editing || m.unavailable.is_some() {
                    return;
                }
                m.document.undo()
            };
            if let Some((_rev, selection)) = result {
                after_content_change(model, doc_key, ops, selection);
            }
        }
        EditorInput::Redo => {
            let result = {
                let Some(m) = model.markdown_doc_mut() else {
                    return;
                };
                if m.doc_key != doc_key || !m.editing || m.unavailable.is_some() {
                    return;
                }
                m.document.redo()
            };
            if let Some((_rev, selection)) = result {
                after_content_change(model, doc_key, ops, selection);
            }
        }
        EditorInput::ToggleFormat(kind) => {
            handle_toggle_format(model, doc_key, kind, ops);
        }
        EditorInput::LinkRequested => {
            if model
                .markdown_doc()
                .is_some_and(|m| m.doc_key == doc_key)
            {
                open_link_prompt(model);
            }
        }
        EditorInput::ToggleTask { block } => {
            let tx = {
                let Some(m) = model.markdown_doc() else {
                    return;
                };
                if m.doc_key != doc_key
                    || !m.editing
                    || m.unavailable.is_some()
                    || m.view_mode != ViewMode::Rich
                {
                    return;
                }
                let ops_edit = Ops::new(m.document.source(), m.document.parsed());
                document::markdown::ops::rich_toggle_task(&ops_edit, block)
            };
            if let Some(tx) = tx {
                apply_editor_tx(model, doc_key, tx, ops);
            }
        }
        EditorInput::OpenLink { dest, wiki } => {
            handle_link_clicked(model, doc_key, &dest, wiki, ops);
        }
        EditorInput::Save => {
            manual_save(model, ops);
        }
    }
}

fn handle_toggle_format(
    model: &mut Model,
    doc_key: u64,
    kind: InlineFormat,
    ops: &mut Vec<ShellOp>,
) {
    let (collapsed, tx) = {
        let Some(m) = model.markdown_doc() else {
            return;
        };
        if m.doc_key != doc_key
            || !m.editing
            || m.unavailable.is_some()
            || m.view_mode != ViewMode::Rich
        {
            return;
        }
        let len = m.document.source().len();
        let (a, b) = ordered_selection(m.selection, len);
        if a == b {
            (true, None)
        } else {
            let ops_edit = Ops::new(m.document.source(), m.document.parsed());
            (
                false,
                document::markdown::ops::rich_toggle_inline(&ops_edit, a, b, kind),
            )
        }
    };
    if collapsed {
        if let Some(m) = model.markdown_doc_mut() {
            m.pending_format = if m.pending_format == Some(kind) {
                None
            } else {
                Some(kind)
            };
            m.link_prompt = None;
        }
        return;
    }
    if let Some(tx) = tx {
        apply_editor_tx(model, doc_key, tx, ops);
    }
}

// ---------------------------------------------------------------------------
// Links and wiki resolution
// ---------------------------------------------------------------------------

fn normalize_wiki_target(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("[[")
        .and_then(|s| s.strip_suffix("]]"))
        .unwrap_or(trimmed);
    inner.split('|').next().unwrap_or(inner).trim().to_owned()
}

fn handle_link_clicked(
    model: &mut Model,
    doc_key: u64,
    dest: &str,
    wiki: bool,
    ops: &mut Vec<ShellOp>,
) {
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    let Some(doc) = model.doc.as_ref() else {
        return;
    };
    if doc.doc_key() != doc_key {
        return;
    }
    let is_markdown = matches!(doc, Doc::Markdown(_));
    let doc_path = doc.path().to_path_buf();
    let doc_rel = relative_path(&vault.root, &doc_path);
    let base_dir_rel = vault_relative_dir(&doc_rel);
    let root = vault.root.clone();
    let vault_gen = vault.generation;

    if wiki {
        if !is_markdown {
            return;
        }
        let target = normalize_wiki_target(dest);
        if target.is_empty() {
            return;
        }
        let Some(wiki_rel) = wiki_target_path(&target) else {
            model.set_notice("That wiki link target is not valid.");
            return;
        };
        if document::classify::classify_path(&wiki_rel) != Some(DocumentKind::Markdown) {
            model.set_notice("Wiki links only open Markdown notes.");
            return;
        }
        let token = model.next_token();
        model.pending_wiki = Some(PendingWiki {
            token,
            target: target.clone(),
        });
        ops.push(ShellOp::ResolveWiki {
            token,
            vault_gen,
            root,
            base_dir: base_dir_rel,
            target,
        });
        return;
    }

    match classify_link_destination(dest).kind {
        LinkKind::Anchor { .. } => {}
        LinkKind::External => {
            // External links are inert: never dispatched to the OS.
        }
        LinkKind::Wiki { .. } => {}
        LinkKind::Local { relative, .. } => {
            let Some(rel) = resolve_local_relative(&base_dir_rel, &relative) else {
                model.set_notice("That link points outside the vault.");
                return;
            };
            if document::classify::classify_path(&rel).is_none() {
                model.set_notice("Only .md, .html and .htm links can be opened.");
                return;
            }
            let path = root.join(rel);
            request_open_doc(model, path, false, ops);
        }
    }
}

fn handle_wiki_resolved(
    model: &mut Model,
    token: u64,
    vault_gen: u64,
    target: String,
    result: Result<WikiResolution, String>,
    ops: &mut Vec<ShellOp>,
) {
    let Some(pending) = model.pending_wiki.as_ref() else {
        return;
    };
    if pending.token != token || vault_gen != model.vault_gen() {
        return;
    }
    let _ = model.pending_wiki.take();
    match result {
        Err(message) => model.set_notice(format!("Could not resolve wiki link: {message}")),
        Ok(WikiResolution::Found(path)) => {
            request_open_doc(model, path, false, ops);
        }
        Ok(WikiResolution::Candidates(mut candidates)) => {
            candidates.sort();
            if candidates.len() == 1 {
                request_open_doc(model, candidates.remove(0), false, ops);
            } else if candidates.is_empty() {
                model.set_notice("That wiki link target could not be found.");
            } else {
                model.modal = Some(Modal::WikiChoose {
                    target,
                    candidates,
                });
            }
        }
        Ok(WikiResolution::Missing { proposed }) => {
            model.modal = Some(Modal::WikiMissing {
                target,
                proposed,
                error: None,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Shell results
// ---------------------------------------------------------------------------

fn handle_shell(model: &mut Model, result: ShellResult, ops: &mut Vec<ShellOp>) {
    match result {
        ShellResult::Ack | ShellResult::QuitAcknowledged => {}
        ShellResult::ConfigLoaded { result } => {
            match result {
                Ok(config) => {
                    apply_config(model, config);
                    model.config_save_error_reported = false;
                }
                Err(message) => {
                    apply_config(model, None);
                    model.set_notice(format!(
                        "Could not read settings; using defaults ({message})."
                    ));
                }
            }
            model.config_loaded = true;
            if let Some(path) = model.initial_file.take() {
                handle_os_open_file(model, path, ops);
            }
        }
        ShellResult::ConfigSaved { result } => match result {
            Ok(()) => model.config_save_error_reported = false,
            Err(message) => {
                if !model.config_save_error_reported {
                    model.config_save_error_reported = true;
                    model.set_notice(format!("Could not save settings: {message}"));
                }
            }
        },
        ShellResult::FolderPicked { path } => {
            if let Some(path) = path {
                let token = model.next_token();
                model.pending_vault = Some(PendingVault {
                    token,
                    source: VaultRequestSource::OpenFolder,
                });
                ops.push(ShellOp::InspectVault { token, path });
            }
        }
        ShellResult::VaultInspected { token, result } => {
            let Some(pending) = model.pending_vault.take() else {
                return;
            };
            if pending.token != token {
                model.pending_vault = Some(pending);
                return;
            }
            match result {
                Err(message) => {
                    if let VaultRequestSource::Recent(path) = pending.source {
                        model.recent_errors.insert(path, message.clone());
                    }
                    model.set_notice(format!("Could not open folder: {message}"));
                }
                Ok(info) => {
                    let open_file = match pending.source {
                        VaultRequestSource::OsFile(file) => Some(file),
                        _ => None,
                    };
                    begin_leave(
                        model,
                        Intent::OpenVault { info, open_file },
                        ops,
                    );
                }
            }
        }
        ShellResult::OpenFileInspected {
            token,
            path: _,
            result,
        } => {
            let Some(pending) = model.pending_file_inspect.as_ref() else {
                return;
            };
            if pending.token != token {
                return;
            }
            model.pending_file_inspect = None;
            match result {
                Err(message) => model.set_notice(message),
                Ok(canonical) => {
                    let inside = model
                        .vault
                        .as_ref()
                        .is_some_and(|v| canonical.starts_with(&v.root) && canonical != v.root);
                    if inside {
                        request_open_doc(model, canonical, false, ops);
                    } else {
                        let dir = canonical
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_default();
                        let token = model.next_token();
                        model.pending_vault = Some(PendingVault {
                            token,
                            source: VaultRequestSource::OsFile(canonical),
                        });
                        ops.push(ShellOp::InspectVault { token, path: dir });
                    }
                }
            }
        }
        ShellResult::DirListed {
            vault_gen,
            dir,
            refresh: _,
            result,
        } => {
            let Some(vault) = model.vault.as_mut() else {
                return;
            };
            if vault.generation != vault_gen {
                return;
            }
            let tracked = vault.dirs.contains_key(&dir);
            match result {
                Ok(entries) => {
                    if tracked {
                        vault.apply_listing(&dir, entries);
                    }
                }
                Err(message) => {
                    if tracked {
                        if let Some(state) = vault.dirs.get_mut(&dir) {
                            state.loading = false;
                            state.error = Some(format!(
                                "Could not read folder “{}”: {message}",
                                display_name(&dir)
                            ));
                        }
                    }
                }
            }
        }
        ShellResult::DocumentLoaded {
            token,
            vault_gen,
            path,
            kind,
            result,
        } => handle_document_loaded(
            model, token, vault_gen, path, kind, result, ops,
        ),
        ShellResult::SaveFinished {
            token,
            doc_key,
            revision,
            path,
            outcome,
        } => handle_save_finished(model, token, doc_key, revision, path, outcome, ops),
        ShellResult::CopyFinished {
            token,
            dir,
            name,
            outcome,
        } => handle_copy_finished(model, token, dir, name, outcome, ops),
        ShellResult::NoteCreated {
            token,
            vault_gen,
            dir,
            name,
            result,
        } => handle_note_created(model, token, vault_gen, dir, name, result, ops),
        ShellResult::FolderCreated {
            token,
            vault_gen,
            dir,
            name,
            result,
        } => handle_folder_created(model, token, vault_gen, dir, name, result, ops),
        ShellResult::DiskChecked {
            doc_key,
            vault_gen,
            path,
            result,
        } => handle_disk_checked(model, doc_key, vault_gen, path, result, ops),
        ShellResult::WikiResolved {
            token,
            vault_gen,
            target,
            result,
        } => handle_wiki_resolved(model, token, vault_gen, target, result, ops),
        ShellResult::TimerFired {
            doc_key,
            revision,
            token,
        } => handle_timer_fired(model, doc_key, revision, token, ops),
    }
}

fn handle_timer_fired(
    model: &mut Model,
    doc_key: u64,
    revision: u64,
    token: u64,
    ops: &mut Vec<ShellOp>,
) {
    let fire = {
        let Some(m) = model.markdown_doc() else {
            return;
        };
        m.doc_key == doc_key
            && m.timer_seq == token
            && m.document.revision() == revision
            && model.autosave
            && m.editing
            && m.conflict.is_none()
            && m.save_error.is_none()
            && m.save_in_flight.is_none()
            && m.is_dirty()
    };
    if fire {
        start_save(model, ops);
    }
}

fn emit_active_disk_check(model: &mut Model, ops: &mut Vec<ShellOp>) {
    let Some(vault) = model.vault.as_ref() else {
        return;
    };
    let root = vault.root.clone();
    let vault_gen = vault.generation;
    let check = match model.doc.as_ref() {
        Some(Doc::Markdown(m)) => {
            if m.save_in_flight.is_some() || m.unavailable.is_some() {
                None
            } else {
                Some((m.doc_key, m.path.clone(), DocumentKind::Markdown))
            }
        }
        Some(Doc::Html(h)) => {
            if h.unavailable.is_some() {
                None
            } else {
                Some((h.doc_key, h.path.clone(), DocumentKind::Html))
            }
        }
        None => None,
    };
    if let Some((doc_key, path, kind)) = check {
        ops.push(ShellOp::CheckDisk {
            doc_key,
            vault_gen,
            root,
            path,
            kind,
        });
    }
}

fn handle_disk_checked(
    model: &mut Model,
    doc_key: u64,
    vault_gen: u64,
    path: PathBuf,
    result: Result<DiskSnapshot, DiskCheckError>,
    ops: &mut Vec<ShellOp>,
) {
    if model.vault_gen() != vault_gen {
        return;
    }
    enum Post {
        None,
        ConflictModal,
        LeaveAfterUnavailable,
    }
    let mut post = Post::None;

    // HTML branch
    if model
        .html_doc()
        .is_some_and(|h| h.doc_key == doc_key && h.path == path)
    {
        match result {
            Err(DiskCheckError::Missing) => {
                if let Some(h) = model.html_doc_mut() {
                    h.unavailable =
                        Some("This file was removed from disk. It has not been recreated.".to_owned());
                    h.revision += 1;
                }
            }
            Err(DiskCheckError::Failed(_)) => {}
            Ok(snapshot) => {
                let differs = model
                    .html_doc()
                    .is_some_and(|h| snapshot.bytes != h.bytes || h.unavailable.is_some());
                if differs {
                    if let Some(h) = model.html_doc_mut() {
                        h.disk_version = Some(snapshot.version);
                        h.bytes = snapshot.bytes;
                        match snapshot.html {
                            Some(Ok(page)) => {
                                h.image_sources = page.images.clone();
                                h.page = page;
                                h.unavailable = None;
                            }
                            Some(Err(message)) => {
                                h.unavailable = Some(format!(
                                    "This page could not be displayed: {message}"
                                ));
                            }
                            None => {
                                h.unavailable =
                                    Some("This page could not be refreshed.".to_owned());
                            }
                        }
                        h.revision += 1;
                    }
                } else if let Some(h) = model.html_doc_mut() {
                    h.disk_version = Some(snapshot.version);
                }
            }
        }
        return;
    }

    if !model
        .markdown_doc()
        .is_some_and(|m| m.doc_key == doc_key && m.path == path)
    {
        return;
    }

    // Markdown branch
    match result {
        Err(DiskCheckError::Missing) => {
            let (dirty, saving, conflict, clean_deleted) = {
                let Some(m) = model.markdown_doc() else {
                    return;
                };
                (
                    m.is_dirty(),
                    m.save_in_flight.is_some(),
                    m.conflict.is_some(),
                    !m.is_dirty(),
                )
            };
            if saving {
                return;
            }
            if dirty {
                if conflict {
                    return;
                }
                if let Some(m) = model.markdown_doc_mut() {
                    m.conflict = Some(ConflictDisk::Deleted);
                    m.timer_seq += 1;
                    m.save_again = false;
                }
                post = Post::ConflictModal;
            } else if clean_deleted {
                if let Some(m) = model.markdown_doc_mut() {
                    if m.unavailable.is_some() {
                        return;
                    }
                    m.unavailable = Some(
                        "This file was deleted from disk. MD Vault will not recreate it."
                            .to_owned(),
                    );
                    m.editing = false;
                    m.view_mode = ViewMode::Rich;
                    m.pending_format = None;
                    m.link_prompt = None;
                    m.timer_seq += 1;
                    m.conflict = None;
                    m.save_error = None;
                }
                if model.pending_leave.is_some() {
                    post = Post::LeaveAfterUnavailable;
                }
            }
        }
        Err(DiskCheckError::Failed(_)) => {}
        Ok(snapshot) => {
            let same = model
                .markdown_doc()
                .is_some_and(|m| snapshot.bytes == m.baseline_bytes);
            if same {
                if let Some(m) = model.markdown_doc_mut() {
                    m.disk_version = Some(snapshot.version);
                }
                return;
            }
            let (dirty, saving, conflict) = {
                let Some(m) = model.markdown_doc() else {
                    return;
                };
                (
                    m.is_dirty(),
                    m.save_in_flight.is_some(),
                    m.conflict.is_some(),
                )
            };
            if dirty {
                if saving || conflict {
                    return;
                }
                if let Some(m) = model.markdown_doc_mut() {
                    m.conflict = Some(ConflictDisk::Modified {
                        bytes: snapshot.bytes,
                        version: snapshot.version,
                    });
                    m.timer_seq += 1;
                    m.save_again = false;
                }
                post = Post::ConflictModal;
            } else {
                match MarkdownDocument::from_bytes(&snapshot.bytes) {
                    Ok(new_doc) => {
                        if let Some(m) = model.markdown_doc_mut() {
                            m.saved_revision = new_doc.revision();
                            m.snapshot = new_doc.snapshot();
                            m.document = new_doc;
                            m.baseline_bytes = snapshot.bytes;
                            m.disk_version = Some(snapshot.version);
                            m.pending_format = None;
                            m.link_prompt = None;
                            m.conflict = None;
                            m.save_error = None;
                            m.save_again = false;
                            m.unavailable = None;
                            m.timer_seq += 1;
                            m.clamp_selection();
                            m.image_sources =
                                collect_markdown_images(m.document.parsed());
                        }
                    }
                    Err(err) => {
                        if let Some(m) = model.markdown_doc_mut() {
                            m.unavailable = Some(format!(
                                "This file could not be displayed: {err}"
                            ));
                            m.editing = false;
                            m.view_mode = ViewMode::Rich;
                            m.pending_format = None;
                            m.link_prompt = None;
                            m.timer_seq += 1;
                            m.conflict = None;
                            m.save_error = None;
                            m.disk_version = Some(snapshot.version);
                        }
                    }
                }
            }
        }
    }
    match post {
        Post::None => {}
        Post::ConflictModal => show_conflict_modal(model),
        Post::LeaveAfterUnavailable => {
            if let Some(intent) = model.pending_leave.take() {
                execute_intent(model, intent, ops);
            }
        }
    }
}
