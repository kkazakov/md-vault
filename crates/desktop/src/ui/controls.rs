use iced::advanced::widget::Id;
use iced::alignment::Alignment::Center;
use iced::widget::{Space, button, container, row, scrollable, text, text_input, tooltip};
use iced::{Border, Color, Fill, Font, Length, Theme, color};
use std::time::Duration;

use super::focus::{self, Target};
use super::icons::{Icon, icon};
pub(super) use super::label::line;
use super::{Palette, View};
use crate::Message;

pub(super) fn heading() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..Font::default()
    }
}

pub(super) fn strong() -> Font {
    Font {
        weight: iced::font::Weight::Semibold,
        ..Font::default()
    }
}

pub(super) fn panel(bg: Color, radius: f32, edge: Color) -> container::Style {
    container::Style {
        background: Some(bg.into()),
        border: Border {
            width: 1.0,
            color: edge,
            radius: radius.into(),
        },
        ..Default::default()
    }
}

pub(super) fn fill(bg: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(bg.into()),
        ..Default::default()
    }
}

pub(super) fn rule<'a>(p: &Palette) -> View<'a> {
    container(Space::new())
        .width(Fill)
        .height(1)
        .style(fill(p.border))
        .into()
}

pub(super) fn separator<'a>(p: &Palette) -> View<'a> {
    container(Space::new())
        .width(1)
        .height(20)
        .style(fill(p.border))
        .into()
}

pub(super) fn tip<'a>(
    item: impl Into<View<'a>>,
    label: impl iced::widget::text::IntoFragment<'a>,
) -> View<'a> {
    tooltip(
        item,
        container(
            text(label)
                .size(12)
                .wrapping(text::Wrapping::WordOrGlyph)
                .color(Color::WHITE),
        )
        .max_width(440)
        .padding([1, 4]),
        tooltip::Position::Bottom,
    )
    .delay(Duration::from_millis(480))
    .gap(5)
    .padding(6)
    .style(|_| panel(color!(0x303047), 6.0, color!(0x50516a)))
    .into()
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Primary,
    Secondary,
    Quiet,
    Selected,
    Segmented,
    Danger,
}

impl Kind {
    pub(super) fn ink(self, p: &Palette) -> Color {
        match self {
            Self::Primary => Color::WHITE,
            Self::Selected | Self::Segmented => p.accent,
            Self::Danger => p.error,
            _ => p.text,
        }
    }
}

pub(super) fn style(p: &Palette, kind: Kind, status: button::Status) -> button::Style {
    let over = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let pressed = matches!(status, button::Status::Pressed);
    let (mut bg, mut edge) = match kind {
        Kind::Primary => (
            if pressed {
                color!(0x4334ac)
            } else if over {
                color!(0x7061e2)
            } else {
                p.primary
            },
            Color::TRANSPARENT,
        ),
        Kind::Secondary => (
            if over { p.hover } else { p.surface },
            if over { p.muted } else { p.border },
        ),
        Kind::Quiet => (
            if over { p.hover } else { Color::TRANSPARENT },
            Color::TRANSPARENT,
        ),
        Kind::Danger => (
            if over {
                Color { a: 0.12, ..p.error }
            } else {
                Color::TRANSPARENT
            },
            Color::TRANSPARENT,
        ),
        Kind::Segmented => (p.surface, p.border),
        Kind::Selected => (p.tint, Color::TRANSPARENT),
    };
    if pressed && kind != Kind::Primary {
        bg = p.tint;
        edge = p.accent;
    }
    let mut ink = kind.ink(p);
    if status == button::Status::Disabled {
        ink = Color { a: 0.55, ..p.muted };
        bg = Color::TRANSPARENT;
    }
    button::Style {
        background: Some(bg.into()),
        text_color: ink,
        border: Border {
            color: edge,
            width: 1.0,
            radius: 7.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn press<'a>(
    p: &'a Palette,
    content: impl Into<View<'a>>,
    kind: Kind,
    action: Option<Message>,
    id: Option<&'static str>,
) -> View<'a> {
    let button = button(content)
        .padding(0)
        .style(move |_, status| style(p, kind, status));
    match action {
        Some(msg) => focus::wrap(
            button.on_press(msg.clone()),
            Target::Action(msg),
            id,
            if kind == Kind::Primary {
                color!(0xf7c75a)
            } else {
                p.accent
            },
        ),
        None => button.into(),
    }
}

pub(super) fn action<'a>(
    p: &'a Palette,
    kind: Kind,
    glyph: Option<Icon>,
    label: &'static str,
    message: Option<Message>,
    id: Option<&'static str>,
) -> View<'a> {
    let mut content = row![].align_y(Center).spacing(7);
    if let Some(glyph) = glyph {
        let ink = if message.is_some() {
            kind.ink(p)
        } else {
            Color { a: 0.55, ..p.muted }
        };
        content = content.push(icon(glyph, 16, ink));
    }
    content = content.push(
        text(label)
            .font(strong())
            .size(13)
            .wrapping(text::Wrapping::None),
    );
    press(
        p,
        container(content).padding([0, 14]).center_y(36),
        kind,
        message,
        id,
    )
}

pub(super) fn tool<'a>(
    p: &'a Palette,
    glyph: Icon,
    help: &'static str,
    active: bool,
    message: Option<Message>,
) -> View<'a> {
    let kind = if active { Kind::Selected } else { Kind::Quiet };
    let ink = if message.is_none() {
        Color { a: 0.48, ..p.muted }
    } else {
        kind.ink(p)
    };
    tip(
        press(
            p,
            container(icon(glyph, 18, ink)).center(32),
            kind,
            message,
            None,
        ),
        help,
    )
}

pub(super) fn segment<'a>(p: &'a Palette, parts: impl IntoIterator<Item = View<'a>>) -> View<'a> {
    container(
        iced::widget::Row::with_children(parts)
            .spacing(2)
            .align_y(Center),
    )
    .padding(3)
    .style(move |_| panel(p.panel_bg, 9.0, p.border))
    .into()
}

pub(super) fn segment_item<'a>(
    p: &'a Palette,
    glyph: Option<Icon>,
    label: &'static str,
    selected: bool,
    event: app::UserEvent,
) -> View<'a> {
    let mut content = row![].align_y(Center).spacing(6);
    if let Some(glyph) = glyph {
        content = content.push(icon(glyph, 16, if selected { p.accent } else { p.muted }));
    }
    content = content.push(text(label).size(13).font(strong()));
    press(
        p,
        container(content).padding([0, 11]).center_y(29),
        if selected {
            Kind::Segmented
        } else {
            Kind::Quiet
        },
        Some(Message::Core(event)),
        None,
    )
}

pub(super) fn field<'a>(
    p: &'a Palette,
    hint: &str,
    value: &str,
    id: Id,
    change: fn(String) -> app::UserEvent,
    submit: app::UserEvent,
    invalid: bool,
) -> View<'a> {
    text_input(hint, value)
        .id(id)
        .size(14)
        .padding([10, 12])
        .on_input(move |s| Message::Core(change(s)))
        .on_submit_maybe((!value.trim().is_empty()).then_some(Message::Core(submit)))
        .style(move |_, status| {
            let focused = matches!(status, text_input::Status::Focused { .. });
            let edge = if invalid {
                p.error
            } else if focused {
                p.accent
            } else if status == text_input::Status::Hovered {
                p.muted
            } else {
                p.border
            };
            text_input::Style {
                background: p.background.into(),
                value: p.text,
                placeholder: p.muted,
                icon: p.muted,
                selection: p.selection,
                border: Border {
                    color: edge,
                    radius: 7.0.into(),
                    width: if focused { 2.0 } else { 1.0 },
                },
            }
        })
        .width(Fill)
        .into()
}

pub(super) fn scroll<'a>(
    p: &'a Palette,
    content: impl Into<View<'a>>,
) -> scrollable::Scrollable<'a, Message> {
    scrollable(content)
        .width(Fill)
        .height(Length::Shrink)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new().width(6).scroller_width(5),
        ))
        .style(move |theme, status| {
            let mut s = scrollable::default(theme, status);
            let rail = &mut s.vertical_rail;
            rail.background = None;
            rail.border = Border::default();
            rail.scroller.border = Border::default().rounded(4);
            let a = if matches!(status, scrollable::Status::Active { .. }) {
                0.38
            } else {
                0.65
            };
            rail.scroller.background = Color { a, ..p.muted }.into();
            s
        })
}
