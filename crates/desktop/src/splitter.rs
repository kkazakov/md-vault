//! Draggable vertical pane divider.

use iced::advanced::layout as iced_layout;
use iced::advanced::renderer::{Quad, Renderer as CoreRenderer};
use iced::advanced::widget::{
    tree::{self, Tag, Tree},
    Widget,
};
use iced::advanced::{mouse, renderer, Shell};
use iced::{Background, Color, Element, Event, Length, Rectangle, Size};

pub struct Splitter<'a, Message> {
    width: f32,
    color: Color,
    hover_color: Color,
    active_color: Color,
    on_press: Message,
    on_move: Box<dyn Fn(f32) -> Message + 'a>,
    on_release: Message,
}

impl<'a, Message> Splitter<'a, Message> {
    pub fn new(
        width: f32,
        color: Color,
        hover_color: Color,
        active_color: Color,
        on_press: Message,
        on_move: impl Fn(f32) -> Message + 'a,
        on_release: Message,
    ) -> Self {
        Self {
            width,
            color,
            hover_color,
            active_color,
            on_press,
            on_move: Box::new(on_move),
            on_release,
        }
    }
}

#[derive(Default)]
struct State {
    dragging: bool,
    hovered: bool,
}

impl<'a, Message: 'a + Clone> From<Splitter<'a, Message>> for Element<'a, Message> {
    fn from(splitter: Splitter<'a, Message>) -> Self {
        Element::new(splitter)
    }
}

impl<'a, Message: 'a + Clone> Widget<Message, iced::Theme, iced::Renderer> for Splitter<'a, Message> {
    fn tag(&self) -> Tag {
        Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &iced_layout::Limits,
    ) -> iced_layout::Node {
        let height = limits.max().height;
        let height = if height.is_finite() && height > 0.0 {
            height
        } else {
            600.0
        };
        iced_layout::Node::new(Size::new(self.width, height))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        widget_layout: iced_layout::Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn iced::advanced::clipboard::Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let bounds = widget_layout.bounds();
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if cursor.is_over(bounds) {
                    state.dragging = true;
                    shell.capture_event();
                    shell.publish(self.on_press.clone());
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let over = cursor.is_over(bounds);
                if over != state.hovered {
                    state.hovered = over;
                    shell.request_redraw();
                }
                if state.dragging {
                    if let Some(position) = cursor.position() {
                        shell.publish((self.on_move)(position.x));
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging {
                    state.dragging = false;
                    shell.capture_event();
                    shell.publish(self.on_release.clone());
                    shell.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _defaults: &renderer::Style,
        widget_layout: iced_layout::Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = widget_layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        let color = if state.dragging {
            self.active_color
        } else if state.hovered {
            self.hover_color
        } else {
            self.color
        };
        let line = Rectangle::new(
            iced::Point::new(bounds.x + bounds.width / 2.0 - 0.5, bounds.y),
            Size::new(1.0, bounds.height),
        );
        renderer.fill_quad(
            Quad {
                bounds: line,
                ..Quad::default()
            },
            Background::Color(color),
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        widget_layout: iced_layout::Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.dragging || cursor.is_over(widget_layout.bounds()) {
            mouse::Interaction::ResizingColumn
        } else {
            mouse::Interaction::None
        }
    }
}
