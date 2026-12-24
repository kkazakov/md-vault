use super::controls::*;
use super::icons::{Icon, icon};
use super::{Palette, THEME_ID, View};
use crate::{Message, Shell};
use app::{NoteWidthMode, ThemePreference, UserEvent};
use iced::alignment::Alignment::Center;
use iced::widget::{Space, column, container, row, text};
use iced::{Color, Fill, Length};

pub(super) fn options(state: &Shell) -> View<'_> {
    let p = &state.editor_theme;
    let settings = state.view.settings;
    let header = row![
        icon(Icon::Options, 22, p.accent),
        text("Options")
            .size(21)
            .font(heading())
            .color(p.text)
            .width(Fill),
        tool(
            p,
            Icon::Close,
            "Close   Esc",
            false,
            Some(Message::ToggleOptions)
        ),
    ]
    .align_y(Center)
    .spacing(10);

    let mut themes = row![].spacing(12).width(Fill);
    for (name, value) in [
        ("System", ThemePreference::System),
        ("Light", ThemePreference::Light),
        ("Dark", ThemePreference::Dark),
    ] {
        let selected = settings.theme == value;
        let mut label = row![text(name).size(13).font(strong()).width(Fill)]
            .align_y(Center)
            .height(20);
        if selected {
            label = label.push(icon(Icon::Check, 16, p.accent));
        }
        let item = column![preview(value), label]
            .width(Fill)
            .spacing(7)
            .padding(9);
        themes = themes.push(press(
            p,
            item,
            if selected {
                Kind::Selected
            } else {
                Kind::Secondary
            },
            Some(Message::Core(UserEvent::SetThemePreference(value))),
            selected.then_some(THEME_ID),
        ));
    }
    let width = row![
        description(p, "Note width", "Use the full page or a centered column."),
        segment(
            p,
            [
                segment_item(
                    p,
                    Some(Icon::Wide),
                    "Wide",
                    settings.note_width == NoteWidthMode::Wide,
                    UserEvent::SetNoteWidth(NoteWidthMode::Wide)
                ),
                segment_item(
                    p,
                    Some(Icon::Narrow),
                    "Narrow",
                    settings.note_width == NoteWidthMode::Narrow,
                    UserEvent::SetNoteWidth(NoteWidthMode::Narrow)
                ),
            ]
        )
    ]
    .spacing(18)
    .align_y(Center);
    let autosave = settings.autosave;
    let track = if autosave { p.primary } else { p.muted };
    let toggle = container(
        container(Space::new())
            .width(16)
            .height(16)
            .style(|_| panel(Color::WHITE, 8.0, Color::TRANSPARENT)),
    )
    .width(42)
    .height(22)
    .padding(3)
    .align_x(if autosave {
        iced::alignment::Horizontal::Right
    } else {
        iced::alignment::Horizontal::Left
    })
    .style(move |_| panel(track, 12.0, Color::TRANSPARENT));
    let help = if autosave {
        "Save one second after you stop typing."
    } else {
        "Save manually with Ctrl+S or the Save button."
    };
    let save = press(
        p,
        row![description(p, "Autosave", help), toggle]
            .spacing(16)
            .align_y(Center)
            .padding([6, 4]),
        Kind::Quiet,
        Some(Message::Core(UserEvent::SetAutosave(!autosave))),
        None,
    );

    column![
        header,
        column![text("Theme").size(14).font(strong()).color(p.text), themes].spacing(10),
        rule(p),
        width,
        rule(p),
        save,
        row![
            text("Changes apply immediately.")
                .size(12)
                .color(p.muted)
                .width(Fill),
            action(
                p,
                Kind::Primary,
                None,
                "Done",
                Some(Message::ToggleOptions),
                None
            )
        ]
        .align_y(Center),
    ]
    .spacing(18)
    .width(Fill)
    .into()
}

fn description<'a>(p: &Palette, name: &'static str, detail: &'static str) -> View<'a> {
    column![
        text(name).size(14).font(strong()).color(p.text),
        text(detail).size(13).color(p.muted)
    ]
    .spacing(4)
    .width(Fill)
    .into()
}

fn preview<'a>(mode: ThemePreference) -> View<'a> {
    let light = Palette::light();
    let dark = Palette::dark();
    let left = if mode == ThemePreference::Dark {
        &dark
    } else {
        &light
    };
    let right = if mode == ThemePreference::Light {
        &light
    } else {
        &dark
    };
    let bar = |color, width| {
        container(Space::new())
            .width(width)
            .height(4)
            .style(move |_| panel(color, 2.0, Color::TRANSPARENT))
    };
    let nav = container(
        column![
            bar(left.primary, Fill),
            bar(left.border, Fill),
            bar(left.border, Fill)
        ]
        .spacing(5),
    )
    .width(Length::FillPortion(2))
    .height(Fill)
    .padding([9, 6])
    .style(fill(left.panel_bg));
    let page = container(
        column![
            bar(right.muted, 34.into()),
            bar(right.border, Fill),
            bar(right.border, Fill),
            bar(right.border, 40.into())
        ]
        .spacing(5),
    )
    .width(Length::FillPortion(4))
    .height(Fill)
    .padding(9)
    .style(fill(right.background));
    let edge = right.border;
    container(row![nav, page].height(50))
        .width(Fill)
        .padding(1)
        .style(move |_| panel(edge, 3.0, edge))
        .into()
}
