use super::controls::*;
use super::icons::{Icon, icon};
use super::{CANCEL_ID, Palette, View};
use crate::{Message, Shell, modal_input_id};
use app::{ConflictChoice, ModalView, SaveErrorChoice, UnsavedChoice, UserEvent};
use iced::Fill;
use iced::alignment::Alignment::Center;
use iced::widget::{Space, column, container, row, text};

fn message<'a>(p: &'a Palette, value: impl iced::widget::text::IntoFragment<'a>) -> View<'a> {
    container(scroll(p, text(value).size(14).color(p.text)))
        .width(Fill)
        .max_height(104)
        .into()
}

pub(super) fn dialog<'a>(state: &'a Shell, modal: &'a ModalView) -> View<'a> {
    use ModalView::*;
    let p = &state.editor_theme;
    let (glyph, title, caution) = match modal {
        NewNote { .. } => (Icon::NewNote, "New note", false),
        NewFolder { .. } => (Icon::NewFolder, "New folder", false),
        SaveCopy { .. } => (Icon::Save, "Save a copy", false),
        Unsaved { .. } => (Icon::Save, "Save changes?", false),
        SaveError { .. } => (Icon::Alert, "Couldn’t save note", true),
        Conflict { deleted, .. } => (
            Icon::Alert,
            if *deleted {
                "File deleted"
            } else {
                "File changed on disk"
            },
            true,
        ),
        ReloadConfirm { .. } => (Icon::Alert, "Reload from disk?", true),
        WikiMissing { .. } => (Icon::NewNote, "Create missing note?", false),
        WikiChoose { .. } => (Icon::Link, "Choose a note", false),
    };
    let header = row![
        icon(glyph, 22, if caution { p.warning } else { p.accent }),
        text(title).size(21).font(heading()).color(p.text)
    ]
    .align_y(Center)
    .spacing(10);
    let mut body = column![header].spacing(16).width(Fill);
    let mut actions = row![Space::new().width(Fill)].spacing(8).align_y(Center);
    let cancel = |title, event| {
        action(
            p,
            Kind::Secondary,
            None,
            title,
            Some(Message::Core(event)),
            Some(CANCEL_ID),
        )
    };
    let choice =
        |kind, title, event| action(p, kind, None, title, Some(Message::Core(event)), None);
    let mut problem = None;
    match modal {
        NewNote {
            dir_label,
            name,
            error,
        }
        | NewFolder {
            dir_label,
            name,
            error,
        }
        | SaveCopy {
            dir_label,
            name,
            error,
            ..
        } => {
            let (hint, label, event, detail) = match modal {
                NewFolder { .. } => (
                    "Folder name",
                    "Create folder",
                    UserEvent::NewFolderSubmit,
                    format!("Location: {dir_label}"),
                ),
                SaveCopy { note_name, .. } => (
                    "File name",
                    "Save copy",
                    UserEvent::SaveCopySubmit,
                    format!("Save a copy of “{note_name}” in {dir_label}."),
                ),
                _ => (
                    "Note name (.md is added automatically)",
                    "Create note",
                    UserEvent::NewNoteSubmit,
                    format!("Location: {dir_label}"),
                ),
            };
            body = body.push(message(p, detail)).push(field(
                p,
                hint,
                name,
                modal_input_id(),
                UserEvent::ModalInput,
                event.clone(),
                error.is_some(),
            ));
            problem = error.as_deref();
            actions = actions
                .push(cancel("Cancel", UserEvent::ModalCancel))
                .push(action(
                    p,
                    Kind::Primary,
                    None,
                    label,
                    (!name.trim().is_empty()).then_some(Message::Core(event)),
                    None,
                ));
        }
        Unsaved { note_name, error } => {
            body = body.push(message(
                p,
                format!("“{note_name}” has unsaved changes. Discarding them can’t be undone."),
            ));
            problem = error.as_deref();
            actions = actions
                .push(cancel(
                    "Cancel",
                    UserEvent::UnsavedChoice(UnsavedChoice::Cancel),
                ))
                .push(choice(
                    Kind::Danger,
                    "Discard",
                    UserEvent::UnsavedChoice(UnsavedChoice::Discard),
                ))
                .push(choice(
                    Kind::Primary,
                    "Save",
                    UserEvent::UnsavedChoice(UnsavedChoice::Save),
                ));
        }
        SaveError {
            note_name,
            message: error,
        } => {
            body = body.push(message(
                p,
                format!(
                    "Your draft of “{note_name}” is still open. Retry or save a separate copy."
                ),
            ));
            problem = Some(error.as_str());
            actions = actions
                .push(cancel(
                    "Cancel",
                    UserEvent::SaveErrorChoice(SaveErrorChoice::Cancel),
                ))
                .push(choice(
                    Kind::Secondary,
                    "Save a copy",
                    UserEvent::SaveErrorChoice(SaveErrorChoice::SaveCopy),
                ))
                .push(choice(
                    Kind::Primary,
                    "Retry",
                    UserEvent::SaveErrorChoice(SaveErrorChoice::Retry),
                ));
        }
        Conflict {
            message: detail,
            deleted,
            ..
        } => {
            body = body.push(message(p, detail));
            actions = actions.push(cancel(
                "Keep editing",
                UserEvent::ConflictChoice(ConflictChoice::KeepEditing),
            ));
            if !deleted {
                actions = actions.push(choice(
                    Kind::Secondary,
                    "Reload disk",
                    UserEvent::ConflictChoice(ConflictChoice::ReloadDisk),
                ));
            }
            actions = actions.push(choice(
                Kind::Primary,
                "Save a copy",
                UserEvent::ConflictChoice(ConflictChoice::SaveCopy),
            ));
        }
        ReloadConfirm { note_name } => {
            body = body.push(message(p, format!("Reloading “{note_name}” will discard your unsaved draft and replace it with the version on disk.")));
            actions = actions
                .push(cancel("Cancel", UserEvent::ReloadConfirm(false)))
                .push(choice(
                    Kind::Danger,
                    "Discard and reload",
                    UserEvent::ReloadConfirm(true),
                ));
        }
        WikiMissing {
            target,
            proposed_label,
            error,
        } => {
            body = body.push(message(
                p,
                format!("No note matches [[{target}]]. Create it at {proposed_label}?"),
            ));
            problem = error.as_deref();
            actions = actions
                .push(cancel("Cancel", UserEvent::ModalCancel))
                .push(choice(
                    Kind::Primary,
                    "Create note",
                    UserEvent::WikiCreateConfirm,
                ));
        }
        WikiChoose { target, candidates } => {
            body = body.push(message(p, format!("Multiple notes match [[{target}]].")));
            let mut list = column![].spacing(4).width(Fill).padding([0, 6]);
            for (index, candidate) in candidates.iter().enumerate() {
                let entry = row![
                    icon(Icon::Note, 16, p.accent),
                    text(&candidate.relative).size(14).width(Fill)
                ]
                .align_y(Center)
                .spacing(8)
                .padding(10);
                list = list.push(press(
                    p,
                    entry,
                    Kind::Secondary,
                    Some(Message::Core(UserEvent::WikiChoose(index))),
                    None,
                ));
            }
            body = body.push(
                container(scroll(p, list))
                    .width(Fill)
                    .max_height((state.window_size.height - 336.0).min(360.0)),
            );
            actions = actions.push(cancel("Cancel", UserEvent::ModalCancel));
        }
    }
    if let Some(error) = problem {
        body = body.push(
            container(scroll(p, text(error).size(13).color(p.error)))
                .max_height(96)
                .width(Fill),
        );
    }
    body.push(Space::new().height(2)).push(actions).into()
}
