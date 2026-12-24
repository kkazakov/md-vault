//! Iced buttons don't participate in focus traversal. Give enabled controls a
//! tab stop and keep operations and input inside the topmost dialog.
use app::{TreeKey, UserEvent};
use iced::advanced::renderer::{Quad, Renderer as _};
use iced::advanced::widget::{Id, Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{Clipboard, Layout, Shell, layout, mouse, overlay, renderer};
use iced::keyboard::{Event as KeyEvent, Key, key::Named};
use iced::{Border, Color, Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector};

use super::{DIVIDER_ID, TREE_ID};
use crate::Message;

pub(super) enum Target {
    Background { blocked: bool },
    Action(Message),
    Tree,
    Divider,
}

impl Target {
    fn key(&self, key: Named, bounds: Rectangle) -> Option<Message> {
        let event = match self {
            Self::Action(message) if matches!(key, Named::Enter | Named::Space) => {
                return Some(message.clone());
            }
            Self::Tree => UserEvent::TreeKey(match key {
                Named::ArrowUp => TreeKey::Up,
                Named::ArrowDown => TreeKey::Down,
                Named::ArrowLeft => TreeKey::Left,
                Named::ArrowRight => TreeKey::Right,
                Named::Enter => TreeKey::Enter,
                Named::Space => TreeKey::Space,
                Named::Home => TreeKey::Home,
                Named::End => TreeKey::End,
                _ => return None,
            }),
            Self::Divider => UserEvent::SplitterChanged(
                bounds.x
                    + match key {
                        Named::ArrowLeft => -16.0,
                        Named::ArrowRight => 16.0,
                        _ => return None,
                    },
            ),
            _ => return None,
        };
        Some(Message::Core(event))
    }
}

pub(super) fn wrap<'a>(
    content: impl Into<Element<'a, Message>>,
    target: Target,
    id: Option<&'static str>,
    ring: Color,
) -> Element<'a, Message> {
    let id = match target {
        Target::Tree => Some(TREE_ID),
        Target::Divider => Some(DIVIDER_ID),
        _ => id,
    };
    Element::new(FocusRegion {
        content: content.into(),
        target,
        id: id.map(Id::new),
        ring,
    })
}

struct FocusRegion<'a> {
    content: Element<'a, Message>,
    target: Target,
    id: Option<Id>,
    ring: Color,
}

impl FocusRegion<'_> {
    fn blocked(&self) -> bool {
        matches!(self.target, Target::Background { blocked: true })
    }
}

#[derive(Default)]
struct State(bool);

impl Focusable for State {
    fn is_focused(&self) -> bool {
        self.0
    }
    fn focus(&mut self) {
        self.0 = true;
    }
    fn unfocus(&mut self) {
        self.0 = false;
    }
}

impl Widget<Message, Theme, Renderer> for FocusRegion<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.blocked() {
            return;
        }
        if !matches!(self.target, Target::Background { .. }) {
            operation.focusable(
                self.id.as_ref(),
                layout.bounds(),
                tree.state.downcast_mut::<State>(),
            );
        }
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.blocked() && !matches!(event, Event::Window(_)) {
            return;
        }
        let state = tree.state.downcast_mut::<State>();
        if state.0 {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                    state.unfocus();
                    shell.request_redraw();
                }
                Event::Keyboard(KeyEvent::KeyPressed {
                    key: Key::Named(key),
                    modifiers,
                    repeat,
                    ..
                }) if !modifiers.command() && !modifiers.alt() => {
                    if let Some(message) = self.target.key(*key, layout.bounds()) {
                        if !repeat || !matches!(key, Named::Space | Named::Enter) {
                            shell.publish(message);
                        }
                        shell.capture_event();
                        return;
                    }
                }
                _ => {}
            }
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        if tree.state.downcast_ref::<State>().0 {
            let mut bounds = layout.bounds();
            if matches!(self.target, Target::Divider) {
                bounds.x += 2.0;
                bounds.width -= 4.0;
            }
            renderer.fill_quad(
                Quad {
                    bounds,
                    border: Border {
                        radius: 7.0.into(),
                        width: 2.0,
                        color: self.ring,
                    },
                    ..Quad::default()
                },
                Color::TRANSPARENT,
            );
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.blocked() {
            return mouse::Interaction::None;
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.blocked() {
            return None;
        }
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
