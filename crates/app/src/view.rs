//! Projection from the internal model to the immutable shell view model.

use std::sync::Arc;

use crate::model::{
    Doc, Modal, Model, base_dir_for, base_dir_label, display_name, name_from_path,
    relative_label,
};
use crate::types::{
    DocumentView, HtmlView, MarkdownView, ModalView, RecentView, SettingsView, VaultView,
    ViewModel, WikiCandidateView,
};

pub fn build_view(model: &Model) -> ViewModel {
    let vault = model.vault.as_ref().map(|vault| VaultView {
        root: vault.root.clone(),
        name: vault.name.clone(),
        tree: vault.flatten(),
        target_dir_label: vault.target_dir_label(),
    });

    let document = match model.doc.as_ref() {
        Some(Doc::Markdown(m)) => Some(DocumentView::Markdown(MarkdownView {
            doc_key: m.doc_key,
            path: m.path.clone(),
            name: m.name.clone(),
            relative: m.relative.clone(),
            snapshot: m.snapshot.clone(),
            editing: m.editing,
            view_mode: m.view_mode,
            selection: m.selection,
            pending_format: m.pending_format,
            status: m.status(model.autosave),
            can_undo: m.document.can_undo(),
            can_redo: m.document.can_redo(),
            link_prompt: m.link_prompt.clone(),
            unavailable: m.unavailable.clone(),
            base_dir: m.base_dir.clone(),
            base_dir_label: m.base_dir_label.clone(),
            image_sources: m.image_sources.clone(),
        })),
        Some(Doc::Html(h)) => Some(DocumentView::Html(HtmlView {
            doc_key: h.doc_key,
            path: h.path.clone(),
            name: h.name.clone(),
            relative: h.relative.clone(),
            page: Arc::clone(&h.page),
            unavailable: h.unavailable.clone(),
            revision: h.revision,
            base_dir: h.base_dir.clone(),
            base_dir_label: h.base_dir_label.clone(),
            image_sources: h.image_sources.clone(),
        })),
        None => None,
    };

    let modal = model.modal.as_ref().map(|modal| match modal {
        Modal::NewNote { dir, name, error } => ModalView::NewNote {
            dir_label: model
                .vault
                .as_ref()
                .map(|v| v.dir_label(dir))
                .unwrap_or_else(|| "Vault root".to_owned()),
            name: name.clone(),
            error: error.clone(),
        },
        Modal::NewFolder { dir, name, error } => ModalView::NewFolder {
            dir_label: model
                .vault
                .as_ref()
                .map(|v| v.dir_label(dir))
                .unwrap_or_else(|| "Vault root".to_owned()),
            name: name.clone(),
            error: error.clone(),
        },
        Modal::Unsaved { error } => ModalView::Unsaved {
            note_name: active_note_name(model),
            error: error.clone(),
        },
        Modal::SaveError { message } => ModalView::SaveError {
            note_name: active_note_name(model),
            message: message.clone(),
        },
        Modal::Conflict { message, deleted } => ModalView::Conflict {
            note_name: active_note_name(model),
            message: message.clone(),
            deleted: *deleted,
        },
        Modal::ReloadConfirm => ModalView::ReloadConfirm {
            note_name: active_note_name(model),
        },
        Modal::SaveCopy { dir, name, error } => ModalView::SaveCopy {
            note_name: active_note_name(model),
            dir_label: model
                .vault
                .as_ref()
                .map(|v| v.dir_label(dir))
                .unwrap_or_else(|| "Vault root".to_owned()),
            name: name.clone(),
            error: error.clone(),
        },
        Modal::WikiMissing {
            target,
            proposed,
            error,
        } => ModalView::WikiMissing {
            target: target.clone(),
            proposed_label: model
                .vault
                .as_ref()
                .map(|v| relative_label(&v.root, proposed))
                .unwrap_or_else(|| display_name(proposed)),
            error: error.clone(),
        },
        Modal::WikiChoose { target, candidates } => ModalView::WikiChoose {
            target: target.clone(),
            candidates: candidates
                .iter()
                .map(|path| WikiCandidateView {
                    path: path.clone(),
                    relative: model
                        .vault
                        .as_ref()
                        .map(|v| relative_label(&v.root, path))
                        .unwrap_or_else(|| display_name(path)),
                })
                .collect(),
        },
    });

    ViewModel {
        config_loaded: model.config_loaded,
        recents: model
            .recents
            .iter()
            .map(|path| RecentView {
                path: path.clone(),
                name: display_name(path),
                path_display: path.to_string_lossy().into_owned(),
                error: model.recent_errors.get(path).cloned(),
            })
            .collect(),
        vault,
        document,
        modal,
        settings: SettingsView {
            autosave: model.autosave,
            note_width: model.note_width,
            splitter_width: model.splitter,
            theme: model.theme,
        },
        notice: model.notice.clone(),
        focus_edit_seq: model.focus_edit_seq,
    }
}

fn active_note_name(model: &Model) -> String {
    match model.doc.as_ref() {
        Some(doc) => name_from_path(doc.path()),
        None => "this note".to_owned(),
    }
}

// Keep helper referenced (also useful to callers/tests).
#[allow(dead_code)]
pub(crate) fn doc_base_dir(root: &std::path::Path, path: &std::path::Path) -> (std::path::PathBuf, String) {
    let base = base_dir_for(root, path);
    let label = base_dir_label(root, &base);
    (base, label)
}
