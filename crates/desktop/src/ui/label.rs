//! Single-line file labels. Keep the unabridged text available to widget operations.
use iced::advanced::text::{self, IntoFragment, Paragraph, Text, paragraph::Plain};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Layout, layout, mouse, renderer};
use iced::{Color, Element, Fill, Font, Length, Pixels, Rectangle, Renderer, Size, Theme};
use unicode_segmentation::UnicodeSegmentation;

use super::View;
use crate::Message;

type Shaped = <Renderer as text::Renderer>::Paragraph;

pub(super) fn line<'a>(
    label: impl IntoFragment<'a>,
    size: u32,
    font: Font,
    color: Color,
) -> View<'a> {
    Element::new(Label {
        label: label.into_fragment(),
        size: Pixels(size as f32),
        font,
        color,
    })
}

struct Label<'a> {
    label: text::Fragment<'a>,
    size: Pixels,
    font: Font,
    color: Color,
}

#[derive(Default)]
struct State {
    full: Plain<Shaped>,
    abbreviated: Option<Shaped>,
}

fn abbreviate(full: &Plain<Shaped>) -> Option<Shaped> {
    let spec = full.as_text();
    if full.min_width() <= spec.bounds.width {
        return None;
    }
    // Use the shaped advances, not a character count: filenames can include
    // combining marks, ligatures and fonts of very different widths.
    let available = (spec.bounds.width - spec.size.0).max(0.0);
    let end = full
        .raw()
        .hit_test(iced::Point::new(available, 0.0))?
        .cursor();
    let mut boundary = spec
        .content
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .take_while(|i| *i <= end)
        .last()?;
    let mut short = String::with_capacity(boundary + '…'.len_utf8());
    loop {
        short.clear();
        short.push_str(spec.content[..boundary].trim_end());
        short.push('…');
        let fit = Shaped::with_text(spec.with_content(short.as_str()));
        if fit.min_width() <= spec.bounds.width || boundary == 0 {
            return Some(fit);
        }
        // Hit testing rounds to the nearest caret. Back up if it rounded up.
        boundary = spec.content[..boundary]
            .grapheme_indices(true)
            .next_back()?
            .0;
    }
}

impl Widget<Message, Theme, Renderer> for Label<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Fill, Length::Fixed(self.size.0 + 6.0))
    }

    fn layout(&mut self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let size = self.size();
        let bounds = limits.resolve(size.width, size.height, Size::ZERO);
        let state = tree.state.downcast_mut::<State>();
        if state.full.update(Text {
            content: &self.label,
            bounds,
            size: self.size,
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Left,
            align_y: iced::alignment::Vertical::Center,
            shaping: text::Shaping::default(),
            wrapping: text::Wrapping::None,
        }) {
            state.abbreviated = abbreviate(&state.full);
        }
        layout::Node::new(bounds)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        defaults: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let state = tree.state.downcast_ref::<State>();
        iced::widget::text::draw(
            renderer,
            defaults,
            bounds,
            state.abbreviated.as_ref().unwrap_or(state.full.raw()),
            iced::widget::text::Style {
                color: Some(self.color),
            },
            &clip,
        );
    }

    fn operate(
        &mut self,
        _: &mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.text(None, layout.bounds(), &self.label);
    }
}
