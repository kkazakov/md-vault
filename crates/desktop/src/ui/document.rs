use super::controls::*;
use super::icons::{Icon, icon, illustration};
use super::{EDIT_ID, HEADER, Palette, View, banner};
use crate::editor::{EditorProps, editor};
use crate::html_view::{HtmlViewerProps, html_viewer};
use crate::{Message, Shell, link_input_id};
use app::{DocumentView, HtmlView, InlineFormat, MarkdownView, SaveStatus, UserEvent, ViewMode};
use iced::alignment::Alignment::Center;
use iced::widget::{Space, column, container, row, text};
use iced::{Fill, Font};

pub(super) fn pane(state: &Shell) -> View<'_> {
    let p = &state.editor_theme;
    let body = match &state.view.document {
        Some(DocumentView::Markdown(m)) => markdown(state, m),
        Some(DocumentView::Html(h)) => html(state, h),
        None => {
            let empty = column![
                illustration(150.0),
                text("Choose a document")
                    .font(heading())
                    .size(23)
                    .color(p.text),
                text("Open a file from the sidebar or create a note.")
                    .size(14)
                    .color(p.muted),
                Space::new().height(6),
                action(
                    p,
                    Kind::Primary,
                    Some(Icon::NewNote),
                    "New note",
                    Some(Message::Core(UserEvent::NewNoteDialog)),
                    None
                )
            ]
            .align_x(Center)
            .spacing(12);
            container(empty).center(Fill).into()
        }
    };
    column![header(state), rule(p), body]
        .width(Fill)
        .height(Fill)
        .into()
}

fn compact(state: &Shell) -> bool {
    !state.sidebar_hidden && state.window_size.width - state.effective_sidebar_width() < 610.0
}

fn header(state: &Shell) -> View<'_> {
    let p = &state.editor_theme;
    let toggle = if state.sidebar_hidden {
        "Show sidebar   Ctrl+\\"
    } else {
        "Hide sidebar   Ctrl+\\"
    };
    let mut bar = row![tool(
        p,
        Icon::Panel,
        toggle,
        false,
        Some(Message::ToggleSidebar)
    )]
    .align_y(Center)
    .spacing(10);
    if state.sidebar_hidden {
        bar = bar.push(tool(
            p,
            Icon::Options,
            "Options   Ctrl+,",
            false,
            Some(Message::ToggleOptions),
        ));
    }
    if let Some(doc) = &state.view.document {
        let (name, relative, glyph) = match doc {
            DocumentView::Markdown(m) => (&m.name, &m.relative, Icon::Note),
            DocumentView::Html(h) => (&h.name, &h.relative, Icon::Html),
        };
        let mut title = column![line(name, 15, strong(), p.text)].width(Fill);
        if let Some((parent, _)) = relative.rsplit_once('/') {
            title = title.push(line(parent, 12, Font::default(), p.muted));
        }
        bar = bar
            .push(separator(p))
            .push(icon(glyph, 19, p.muted))
            .push(container(tip(title, relative)).width(Fill));
        if let DocumentView::Markdown(m) = doc {
            if m.editing {
                let (label, color, glyph) = match m.status {
                    SaveStatus::Saved => ("Saved", p.success, Icon::Check),
                    SaveStatus::Saving => ("Saving…", p.muted, Icon::Save),
                    SaveStatus::Unsaved => ("Unsaved", p.warning, Icon::Edit),
                    SaveStatus::Conflict => ("Conflict", p.error, Icon::Alert),
                    SaveStatus::Error => ("Save failed", p.error, Icon::Alert),
                };
                bar = bar.push(
                    row![icon(glyph, 15, color), text(label).size(13).color(color)]
                        .align_y(Center)
                        .spacing(5),
                );
                let save = (!matches!(m.status, SaveStatus::Saved))
                    .then_some(Message::Core(UserEvent::ToolbarSave));
                bar = bar.push(if compact(state) {
                    tool(p, Icon::Save, "Save   Ctrl+S", false, save)
                } else {
                    tip(
                        action(p, Kind::Secondary, Some(Icon::Save), "Save", save, None),
                        "Save   Ctrl+S",
                    )
                });
            } else {
                bar = bar.push(read_only(p));
            }
            let (glyph, name, help) = if m.editing {
                (Icon::Check, "Done", "Finish editing   Ctrl+Enter")
            } else {
                (Icon::Edit, "Edit", "Edit note   Ctrl+Enter")
            };
            let edit = action(
                p,
                Kind::Primary,
                Some(glyph),
                name,
                m.unavailable
                    .is_none()
                    .then_some(Message::Core(UserEvent::ToggleEdit)),
                Some(EDIT_ID),
            );
            bar = bar.push(tip(edit, help));
        } else {
            bar = bar
                .push(text("HTML").size(12).font(strong()).color(p.warning))
                .push(separator(p))
                .push(read_only(p));
        }
    } else if state.sidebar_hidden {
        if let Some(vault) = &state.view.vault {
            bar = bar.push(line(&vault.name, 15, strong(), p.text));
        }
    }
    container(bar)
        .padding([0, 18])
        .center_y(HEADER)
        .width(Fill)
        .into()
}

fn read_only<'a>(p: &Palette) -> View<'a> {
    row![
        icon(Icon::Lock, 15, p.muted),
        text("Read-only").size(13).color(p.muted)
    ]
    .align_y(Center)
    .spacing(6)
    .into()
}

fn tools<'a>(state: &'a Shell, m: &MarkdownView) -> View<'a> {
    let p = &state.editor_theme;
    let rich = m.view_mode == ViewMode::Rich;
    let modes = segment(
        p,
        [
            segment_item(
                p,
                None,
                "Rich",
                rich,
                UserEvent::SetViewMode(ViewMode::Rich),
            ),
            segment_item(
                p,
                None,
                "Source",
                !rich,
                UserEvent::SetViewMode(ViewMode::Source),
            ),
        ],
    );
    let mut bar = row![
        modes,
        Space::new().width(4),
        separator(p),
        Space::new().width(4)
    ]
    .align_y(Center)
    .spacing(2);
    if rich {
        for (glyph, hint, fmt) in [
            (Icon::Bold, "Bold   Ctrl+B", InlineFormat::Bold),
            (Icon::Italic, "Italic   Ctrl+I", InlineFormat::Italic),
            (
                Icon::Strike,
                "Strikethrough   Ctrl+Shift+X",
                InlineFormat::Strikethrough,
            ),
            (Icon::Html, "Inline code   Ctrl+E", InlineFormat::Code),
        ] {
            bar = bar.push(tool(
                p,
                glyph,
                hint,
                m.pending_format == Some(fmt),
                Some(Message::Core(UserEvent::ToolbarFormat(fmt))),
            ));
        }
        bar = bar
            .push(tool(
                p,
                Icon::Link,
                "Insert link   Ctrl+K",
                m.link_prompt.is_some(),
                Some(Message::Core(UserEvent::ToolbarLink)),
            ))
            .push(Space::new().width(4))
            .push(separator(p))
            .push(Space::new().width(4));
    }
    bar = bar
        .push(tool(
            p,
            Icon::Undo,
            "Undo   Ctrl+Z",
            false,
            m.can_undo.then_some(Message::Core(UserEvent::ToolbarUndo)),
        ))
        .push(tool(
            p,
            Icon::Redo,
            "Redo   Ctrl+Shift+Z",
            false,
            m.can_redo.then_some(Message::Core(UserEvent::ToolbarRedo)),
        ));
    if !compact(state) {
        bar = bar.push(Space::new().width(Fill)).push(
            row![
                icon(Icon::Edit, 15, p.accent),
                text("Editing").size(13).font(strong()).color(p.accent)
            ]
            .align_y(Center)
            .spacing(6)
            .padding([0, 5]),
        );
    }
    container(bar)
        .width(Fill)
        .padding([0, 14])
        .center_y(52)
        .into()
}

fn markdown<'a>(state: &'a Shell, m: &'a MarkdownView) -> View<'a> {
    let p = &state.editor_theme;
    let mut chrome = column![].width(Fill);
    if m.editing {
        chrome = chrome.push(tools(state, m)).push(rule(p));
    }
    if let Some(message) = &m.unavailable {
        chrome = chrome.push(banner(p, message, false)).push(rule(p));
    }
    if let Some(dest) = &m.link_prompt {
        let input = field(
            p,
            "Link destination",
            dest,
            link_input_id(),
            UserEvent::LinkPromptChanged,
            UserEvent::LinkPromptSubmit,
            false,
        );
        let link = row![
            icon(Icon::Link, 18, p.accent),
            input,
            action(
                p,
                Kind::Secondary,
                None,
                "Cancel",
                Some(Message::Core(UserEvent::LinkPromptCancel)),
                None
            ),
            action(
                p,
                Kind::Primary,
                None,
                "Insert",
                (!dest.trim().is_empty()).then_some(Message::Core(UserEvent::LinkPromptSubmit)),
                None
            )
        ]
        .align_y(Center)
        .spacing(9)
        .padding([10, 18]);
        chrome = chrome
            .push(container(link).style(fill(p.panel_bg)))
            .push(rule(p));
    }
    if m.snapshot.source.is_empty() && !m.editing && m.unavailable.is_none() {
        chrome = chrome.push(
            container(
                text("This note is empty. Choose Edit to start writing.")
                    .size(14)
                    .color(p.muted),
            )
            .padding([20, 24]),
        );
    }
    let doc_key = m.doc_key;
    let doc = editor(
        EditorProps {
            doc: &m.snapshot,
            doc_key,
            mode: if m.editing {
                m.view_mode
            } else {
                ViewMode::Rich
            },
            editable: m.editing,
            selection: m.selection,
            pending_format: m.pending_format,
            width_mode: state.view.settings.note_width,
            images: &state.active_images,
            images_rev: state.images_rev,
            theme: p,
            placeholder: "Start writing…",
        },
        move |event| Message::Editor { doc_key, event },
    );
    column![chrome, doc].width(Fill).height(Fill).into()
}

fn html<'a>(state: &'a Shell, h: &'a HtmlView) -> View<'a> {
    let doc_key = h.doc_key;
    html_viewer(
        HtmlViewerProps {
            doc_key,
            revision: h.revision,
            page: &h.page,
            images: &state.active_images,
            images_rev: state.images_rev,
            theme: &state.editor_theme,
            unavailable: h.unavailable.as_deref(),
        },
        move |event| Message::Html { doc_key, event },
    )
    .into()
}
