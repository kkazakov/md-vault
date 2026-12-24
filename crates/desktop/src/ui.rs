//! Desktop window composition and vault navigation.
mod controls;
mod dialogs;
mod document;
mod focus;
mod icons;
mod label;
mod options;

use app::{TreeRow, TreeRowKind, UserEvent, VaultView};
use iced::alignment::Alignment::Center;
use iced::widget::{
    Space, button, column, container, mouse_area, opaque, operation, row, stack, text,
};
use iced::{Color, Element, Fill, Font, Length, Task};

use crate::editor::EditorTheme as Palette;
use crate::splitter::Splitter;
use crate::{Message, Shell};
use controls::*;
use focus::Target;
use icons::{Icon, icon, illustration};

type View<'a> = Element<'a, Message>;
pub(super) const EDIT_ID: &str = "mdvault.edit";
pub(super) const THEME_ID: &str = "mdvault.theme";
pub(super) const CANCEL_ID: &str = "mdvault.cancel";
pub(super) const TREE_ID: &str = "mdvault.tree";
pub(super) const DIVIDER_ID: &str = "mdvault.divider";
const TREE_SCROLL: &str = "mdvault.files";
pub(super) const TREE_ROW: f32 = 34.0;
const HEADER: f32 = 68.0;
const ACTIONS: f32 = 56.0;
const FOOTER: f32 = 58.0;
pub(super) const TREE_CHROME: f32 = HEADER + ACTIONS + FOOTER + 2.0;

pub(super) fn scroll_tree(y: f32) -> Task<Message> {
    operation::scroll_to(
        TREE_SCROLL,
        operation::AbsoluteOffset {
            x: None,
            y: Some(y),
        },
    )
}

pub(super) fn view(state: &Shell) -> View<'_> {
    let p = &state.editor_theme;
    let content = match &state.view.vault {
        None => launch(state),
        Some(vault) => workspace(state, vault),
    };
    let mut notices = column![].width(Fill);
    if let Some(notice) = &state.view.notice {
        notices = notices.push(banner(p, notice, true));
    }
    let base = column![notices, content].width(Fill).height(Fill);
    let blocked = state.view.modal.is_some() || state.options_open;
    // Keep the editor at the same tree position across dialogs and notices.
    let mut window = stack![focus::wrap(
        base,
        Target::Background { blocked },
        None,
        p.accent
    )];
    if blocked {
        let body = if let Some(modal) = &state.view.modal {
            dialogs::dialog(state, modal)
        } else {
            options::options(state)
        };
        let card = container(body)
            .width(528)
            .padding(26)
            .style(move |_| panel(p.surface, 16.0, p.border));
        let layer = container(opaque(card))
            .center(Fill)
            .padding(20)
            .style(fill(Color::from_rgba8(8, 10, 28, 0.48)));
        let mut area = mouse_area(layer);
        if state.options_open {
            area = area.on_press(Message::ToggleOptions);
        }
        window = window.push(opaque(area));
    }
    window.width(Fill).height(Fill).into()
}

fn banner<'a>(p: &'a Palette, message: &'a str, dismiss: bool) -> View<'a> {
    let ink = if dismiss { p.warning } else { p.error };
    let label = container(scroll(p, text(message).size(13).color(ink)))
        .max_height(68)
        .width(Fill);
    let mut bar = row![icon(Icon::Alert, 18, ink), label]
        .align_y(Center)
        .spacing(10);
    if dismiss {
        bar = bar.push(tool(
            p,
            Icon::Close,
            "Dismiss",
            false,
            Some(Message::Core(UserEvent::DismissNotice)),
        ));
    }
    container(bar)
        .padding([8, 18])
        .width(Fill)
        .style(fill(p.surface))
        .into()
}

fn launch(state: &Shell) -> View<'_> {
    let p = &state.editor_theme;
    let recents = &state.view.recents;
    let open = row![
        icon(Icon::Open, 20, Color::WHITE),
        text("Open folder").font(strong()).size(15),
        Space::new().width(18),
        text("Ctrl+O").size(12).color(Color {
            a: 0.86,
            ..Color::WHITE
        })
    ]
    .align_y(Center)
    .spacing(10);
    let intro = column![
        illustration(208.0),
        text("MD Vault").font(heading()).size(35).color(p.text),
        text("Open a folder of Markdown notes and HTML pages. Your files stay where they are.")
            .width(310)
            .align_x(Center)
            .size(15)
            .color(p.muted),
        Space::new().height(9),
        press(
            p,
            container(open).center_y(46).padding([0, 20]),
            Kind::Primary,
            Some(Message::Core(UserEvent::OpenFolder)),
            None
        ),
    ]
    .spacing(12)
    .align_x(Center);
    let welcome = container(intro)
        .center(Fill)
        .padding(20)
        .style(fill(p.panel_bg));
    let mut main = row![welcome].height(Fill).width(Fill);
    if !recents.is_empty() {
        let mut list = column![].spacing(3).width(Fill);
        for recent in recents {
            let mut labels = column![
                line(&recent.name, 15, strong(), p.text),
                line(&recent.path_display, 12, Font::default(), p.muted),
            ]
            .spacing(1)
            .width(Fill);
            if let Some(error) = &recent.error {
                labels = labels.push(text(error).size(12).color(p.error));
            }
            let item = row![icon(Icon::Folder, 20, p.accent), labels]
                .spacing(12)
                .align_y(Center)
                .padding([10, 9]);
            let open = press(
                p,
                item,
                Kind::Quiet,
                Some(Message::Core(UserEvent::OpenRecent(recent.path.clone()))),
                None,
            );
            let remove = tool(
                p,
                Icon::Close,
                "Remove from recent vaults",
                false,
                Some(Message::Core(UserEvent::RemoveRecent(recent.path.clone()))),
            );
            list = list.push(
                row![
                    container(tip(open, &recent.path_display)).width(Fill),
                    remove
                ]
                .spacing(4)
                .align_y(Center)
                .padding([0, 6]),
            );
        }
        let height = (state.window_size.height - 200.0).clamp(160.0, 480.0);
        let recent = column![
            text("Recent vaults").size(20).font(heading()).color(p.text),
            rule(p),
            container(scroll(p, list)).max_height(height).width(Fill)
        ]
        .spacing(14);
        main = main.push(
            container(container(recent).max_width(468))
                .center(Fill)
                .padding(30)
                .style(fill(p.background)),
        );
    }
    let menu = action(
        p,
        Kind::Quiet,
        Some(Icon::Options),
        "Options",
        Some(Message::ToggleOptions),
        None,
    );
    let settings = container(tip(menu, "Options   Ctrl+,"))
        .width(Fill)
        .align_x(iced::alignment::Horizontal::Right)
        .padding(16);
    stack![main, settings].into()
}

fn workspace<'a>(state: &'a Shell, vault: &'a VaultView) -> View<'a> {
    let p = &state.editor_theme;
    let mut left = row![].height(Fill);
    if !state.sidebar_hidden {
        let divider = Splitter::new(
            7.0,
            p.border,
            p.accent,
            p.primary,
            Message::SplitterPressed,
            Message::SplitterMoved,
            Message::SplitterReleased,
        );
        left = left.push(sidebar(state, vault)).push(focus::wrap(
            divider,
            Target::Divider,
            None,
            p.accent,
        ));
    }
    container(row![left, document::pane(state)].width(Fill).height(Fill))
        .style(fill(p.background))
        .into()
}

fn sidebar<'a>(state: &'a Shell, vault: &'a VaultView) -> View<'a> {
    let p = &state.editor_theme;
    let width = state.effective_sidebar_width();
    let compact = width < 252.0;
    let path = vault.root.to_string_lossy();
    let label = column![
        line(&vault.name, 15, heading(), p.text),
        line(path.clone(), 12, Font::default(), p.muted)
    ]
    .width(Fill);
    let mut header = row![]
        .align_y(Center)
        .spacing(8)
        .padding([0, 12])
        .height(HEADER);
    if width >= 210.0 {
        header = header.push(illustration(46.0));
    }
    header = header
        .push(container(tip(label, path)).width(Fill))
        .push(tool(
            p,
            Icon::Open,
            "Open another folder   Ctrl+O",
            false,
            Some(Message::Core(UserEvent::OpenFolder)),
        ));

    let create =
        |glyph, title: &'static str, hidden: bool, event, help: &'static str| -> View<'a> {
            let mut content = row![icon(glyph, 17, p.accent)].spacing(7).align_y(Center);
            if !hidden {
                content = content.push(
                    text(title)
                        .size(13)
                        .font(strong())
                        .wrapping(text::Wrapping::None),
                );
            }
            let button = press(
                p,
                container(content).center_x(Fill).center_y(36),
                Kind::Secondary,
                Some(Message::Core(event)),
                None,
            );
            container(tip(button, help))
                .width(if hidden { Length::Fixed(40.0) } else { Fill })
                .into()
        };
    let note: View<'a> = create(
        Icon::NewNote,
        "New note",
        width < 178.0,
        UserEvent::NewNoteDialog,
        "New note   Ctrl+N",
    );
    let folder: View<'a> = create(
        Icon::NewFolder,
        "New folder",
        compact,
        UserEvent::NewFolderDialog,
        "New folder   Ctrl+Shift+N",
    );
    let actions = container(row![note, folder].spacing(8))
        .padding([0, 12])
        .center_x(Fill)
        .height(ACTIONS)
        .align_y(Center);

    let mut files = column![].width(Fill).padding([0, 9]);
    if vault.tree.is_empty() {
        files = files
            .push(container(text("No notes or folders yet.").size(13).color(p.muted)).padding(12));
    }
    for item in &vault.tree {
        files = files.push(tree_row(p, item, width));
    }
    let list = scroll(p, files)
        .id(TREE_SCROLL)
        .height(Fill)
        .on_scroll(Message::TreeScrolled);
    let tree = focus::wrap(list, Target::Tree, None, p.accent);
    let mut settings = row![
        icon(Icon::Options, 18, p.muted),
        text("Options").size(14).font(strong()),
        Space::new().width(Fill)
    ]
    .align_y(Center)
    .spacing(10)
    .padding([0, 10])
    .height(38);
    if width > 185.0 {
        settings = settings.push(text("Ctrl+,").size(12).color(p.muted));
    }
    let menu = press(p, settings, Kind::Quiet, Some(Message::ToggleOptions), None);
    let footer = container(menu)
        .padding([0, 10])
        .width(Fill)
        .center_y(FOOTER);
    container(column![header, actions, rule(p), tree, rule(p), footer].height(Fill))
        .width(width)
        .height(Fill)
        .style(fill(p.panel_bg))
        .into()
}

fn tree_row<'a>(p: &'a Palette, item: &'a TreeRow, width: f32) -> View<'a> {
    use TreeRowKind::*;
    let indent = (f32::from(item.depth) * 16.0).min((width - 166.0).max(0.0));
    let mut row = row![Space::new().width(indent)]
        .height(TREE_ROW)
        .align_y(Center)
        .padding([0, 6]);
    let glyph = match item.kind {
        Error | Loading => {
            let color = if item.kind == Error { p.error } else { p.muted };
            return tip(
                row.push(line(&item.name, 12, Font::default(), color)),
                &item.name,
            );
        }
        Folder if item.expanded => Icon::Open,
        Folder => Icon::Folder,
        Html => Icon::Html,
        Markdown => Icon::Note,
    };
    let folder = item.kind == Folder;
    let ink = if item.active { p.accent } else { p.text };
    let glyph_ink = if item.active || folder {
        p.accent
    } else if item.kind == Html {
        p.warning
    } else {
        p.muted
    };
    if folder {
        row = row.push(icon(
            if item.expanded {
                Icon::Down
            } else {
                Icon::Right
            },
            13,
            p.muted,
        ));
    } else {
        row = row.push(Space::new().width(13));
    }
    let font = if item.active || folder {
        strong()
    } else {
        Font::default()
    };
    row = row
        .push(Space::new().width(5))
        .push(icon(glyph, 17, glyph_ink))
        .push(Space::new().width(9))
        .push(line(&item.name, 14, font, ink));
    if item.kind == Html {
        row = row.push(icon(Icon::Lock, 14, p.muted));
    }
    let kind = if item.active {
        Kind::Selected
    } else {
        Kind::Quiet
    };
    let entry = button(row)
        .width(Fill)
        .padding(0)
        .style(move |_, status| {
            let mut s = style(p, kind, status);
            if item.selected && !item.active {
                s.background = Some(p.hover.into());
                s.border.color = p.accent;
            }
            s
        })
        .on_press_with(move || Message::Core(UserEvent::TreeRowClicked(item.path.clone())));
    if item.kind == Html {
        tip(entry, format!("{} — HTML, read-only", item.name))
    } else {
        tip(entry, &item.name)
    }
}
