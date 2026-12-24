//! Custom document editor widget: shaped rich text and source view with
//! hit testing, selection, clipboard, undo hooks and IME support.

pub mod layout;
pub mod theme;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use document::markdown::{
    Bias, BlockKind, EditTransaction, InlineContent, InlineFormat, MarkdownSnapshot, Ops,
    ParsedDoc, RichPoint, RichSelection, SpanKind, Table, parse_markdown, preview_edits,
};
use iced::time::{Duration, Instant};
use iced::advanced::clipboard::{self, Clipboard};
use iced::advanced::graphics::text::{Raw as RawText, Renderer as GraphicsTextRenderer};
use iced::advanced::image::Renderer as ImageRenderer;
use iced::advanced::input_method::{self, InputMethod, Preedit, Purpose};
use iced::advanced::renderer::{Quad, Renderer as CoreRenderer};
use iced::advanced::text::{
    Alignment as TextAlignment, LineHeight, Renderer as TextRenderer, Shaping,
    Text as CoreText, Wrapping,
};
use iced::advanced::layout as iced_layout;
use iced::advanced::widget::{
    self,
    tree::{self, Tag, Tree},
    Id, Widget,
};
use iced::advanced::{mouse, renderer, Shell};
type WidgetLayout<'a> = iced_layout::Layout<'a>;
use iced::alignment::Vertical as VerticalAlign;
use iced::keyboard::{self, key};
use iced::{Background, Border, Color, Event, Length, Pixels, Point, Rectangle, Size};
use unicode_segmentation::UnicodeSegmentation;

use layout::{
    BlockBox, BlockGeometry, CellLayout, HitInfo, ImageLayoutState,
    Layout, LayoutParams, MarkerKind, TextCore, block_box, build_layout, caret_in_layout,
    hit_test, layout_key, source_disp_range,
    source_pos_at_disp, source_selection_for_disp, text_core_for,
};
pub use theme::{EditorTheme, ImageState, NoteWidthMode, ViewMode};

pub const EDITOR_ID: &str = "md-vault.editor";

pub fn editor_id() -> Id {
    Id::new(EDITOR_ID)
}

#[derive(Debug, Clone)]
pub enum EditorEvent {
    SelectionChanged { anchor: usize, head: usize },
    Edit(EditTransaction),
    Undo,
    Redo,
    ToggleFormat(InlineFormat),
    LinkRequested,
    ToggleTask { block: usize },
    OpenLink { dest: String, wiki: bool },
    Save,
    Blur,
}

pub struct EditorProps<'a> {
    pub doc: &'a MarkdownSnapshot,
    pub doc_key: u64,
    pub mode: ViewMode,
    pub editable: bool,
    pub selection: (usize, usize),
    pub pending_format: Option<InlineFormat>,
    pub width_mode: NoteWidthMode,
    pub images: &'a HashMap<String, ImageState>,
    pub images_rev: u64,
    pub theme: &'a EditorTheme,
    pub placeholder: &'a str,
}

pub struct Editor<'a, Message> {
    id: Id,
    doc: &'a MarkdownSnapshot,
    doc_key: u64,
    mode: ViewMode,
    editable: bool,
    selection: (usize, usize),
    pending_format: Option<InlineFormat>,
    width_mode: NoteWidthMode,
    images: &'a HashMap<String, ImageState>,
    images_rev: u64,
    theme: &'a EditorTheme,
    placeholder: &'a str,
    on_event: Box<dyn Fn(EditorEvent) -> Message + 'a>,
}

pub fn editor<'a, Message>(
    props: EditorProps<'a>,
    on_event: impl Fn(EditorEvent) -> Message + 'a,
) -> Editor<'a, Message> {
    Editor {
        id: editor_id(),
        doc: props.doc,
        doc_key: props.doc_key,
        mode: props.mode,
        editable: props.editable,
        selection: props.selection,
        pending_format: props.pending_format,
        width_mode: props.width_mode,
        images: props.images,
        images_rev: props.images_rev,
        theme: props.theme,
        placeholder: props.placeholder,
        on_event: Box::new(on_event),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    Select,
    Scrollbar,
}

#[derive(Debug, Clone)]
struct DragState {
    mode: DragMode,
    /// Rich display anchor (or source display offset when `source` is true).
    rich_anchor: Option<RichPoint>,
    source_anchor_disp: usize,
    scroll_offset: f32,
}

#[derive(Debug, Clone)]
struct ClickRecord {
    at: Instant,
    position: Point,
    count: u8,
}

struct State {
    doc_key: u64,
    layout: Option<Layout>,
    focused: bool,
    window_focused: bool,
    focus_time: Instant,
    now: Instant,
    preedit: Option<Preedit>,
    drag: Option<DragState>,
    last_click: Option<ClickRecord>,
    scroll_y: f32,
    hscroll: HashMap<usize, f32>,
    preferred_x: Option<f32>,
    last_auto_scroll_revision: u64,
    modifiers: keyboard::Modifiers,
    // Local optimistic state bridging batched events before the core echoes
    // the new document snapshot and selection back through props.
    synced: bool,
    local_source: Arc<str>,
    local_parsed: Arc<ParsedDoc>,
    local_selection: (usize, usize),
    local_pending: Option<InlineFormat>,
    props_revision: u64,
    props_source: Arc<str>,
    props_selection: (usize, usize),
    props_pending: Option<InlineFormat>,
}

impl State {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            doc_key: 0,
            layout: None,
            focused: false,
            window_focused: true,
            focus_time: now,
            now,
            preedit: None,
            drag: None,
            last_click: None,
            scroll_y: 0.0,
            hscroll: HashMap::new(),
            preferred_x: None,
            last_auto_scroll_revision: 0,
            modifiers: keyboard::Modifiers::default(),
            synced: false,
            local_source: Arc::from(""),
            local_parsed: Arc::new(parse_markdown("")),
            local_selection: (0, 0),
            local_pending: None,
            props_revision: 0,
            props_source: Arc::from(""),
            props_selection: (0, 0),
            props_pending: None,
        }
    }

    fn reset_for_doc(&mut self, doc_key: u64) {
        self.doc_key = doc_key;
        self.drag = None;
        self.last_click = None;
        self.scroll_y = 0.0;
        self.hscroll.clear();
        self.preferred_x = None;
        self.preedit = None;
        self.focused = false;
        self.last_auto_scroll_revision = 0;
        self.modifiers = keyboard::Modifiers::default();
        self.synced = false;
    }

    fn blink_visible(&self) -> bool {
        if !self.focused {
            return false;
        }
        let elapsed = self.now.saturating_duration_since(self.focus_time).as_millis();
        elapsed % 1060 < 580
    }
}

impl widget::operation::Focusable for State {
    fn is_focused(&self) -> bool {
        self.focused
    }

    fn focus(&mut self) {
        self.focused = true;
        self.focus_time = Instant::now();
        self.now = self.focus_time;
    }

    fn unfocus(&mut self) {
        self.focused = false;
        self.preedit = None;
        self.drag = None;
    }
}

impl<'a, Message> Widget<Message, iced::Theme, iced::Renderer> for Editor<'a, Message> {
    fn tag(&self) -> Tag {
        Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &iced_layout::Limits,
    ) -> iced_layout::Node {
        let max = limits.max();
        let width = if max.width.is_finite() && max.width > 10.0 {
            max.width
        } else {
            800.0
        };
        let height = if max.height.is_finite() && max.height > 10.0 {
            max.height
        } else {
            600.0
        };
        let state = tree.state.downcast_mut::<State>();
        self.ensure_layout(state, width, height);
        iced_layout::Node::new(Size::new(width, height))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        widget_layout: WidgetLayout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let bounds = widget_layout.bounds();
        let state = tree.state.downcast_mut::<State>();
        if state.doc_key != self.doc_key && state.layout.is_some() {
            let key = self.doc_key;
            state.reset_for_doc(key);
        }
        self.sync_local(state);
        self.ensure_layout(state, bounds.width, bounds.height);

        match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                state.now = *now;
                if state.focused && self.editable {
                    let elapsed = state
                        .now
                        .saturating_duration_since(state.focus_time)
                        .as_millis();
                    let into = (elapsed % 1060) as u64;
                    let until = if into < 580 { 580 - into } else { 1060 - into };
                    shell.request_redraw_at(state.now + Duration::from_millis(until));
                    let ime = self.input_method(state, bounds);
                    shell.request_input_method(&ime);
                } else {
                    shell.request_input_method(&InputMethod::<String>::Disabled);
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                state.window_focused = false;
                shell.request_redraw();
            }
            Event::Window(iced::window::Event::Focused) => {
                state.window_focused = true;
                shell.request_redraw();
            }
            Event::Mouse(mouse_event) => {
                if self.handle_mouse(state, bounds, mouse_event, &cursor, clipboard, shell) {
                    shell.capture_event();
                }
            }
            Event::Keyboard(keyboard_event) => {
                if let keyboard::Event::ModifiersChanged(modifiers) = keyboard_event {
                    state.modifiers = *modifiers;
                    return;
                }
                if let keyboard::Event::KeyPressed { modifiers, .. } = keyboard_event {
                    state.modifiers = *modifiers;
                }
                if self.handle_keyboard(state, bounds, keyboard_event, clipboard, shell) {
                    shell.capture_event();
                }
            }
            Event::InputMethod(ime) => {
                if state.focused
                    && self.editable
                    && self.handle_ime(state, bounds, ime, shell)
                {
                    shell.capture_event();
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
        style: &renderer::Style,
        widget_layout: WidgetLayout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = widget_layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        let _ = style;
        renderer.fill_quad(
            Quad {
                bounds,
                ..Quad::default()
            },
            Background::Color(self.theme.background),
        );
        let Some(doc_layout) = state.layout.as_ref() else {
            return;
        };
        let visible = Rectangle::new(
            bounds.position(),
            Size::new((bounds.width - 10.0).max(1.0), bounds.height),
        );
        renderer.with_layer(bounds, |renderer| {
            self.draw_document(renderer, bounds, visible, state, doc_layout);
            self.draw_scrollbar(renderer, bounds, state, doc_layout);
        });
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        widget_layout: WidgetLayout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn widget::operation::Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        operation.focusable(Some(&self.id), widget_layout.bounds(), state);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        widget_layout: WidgetLayout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bounds = widget_layout.bounds();
        let Some(pos) = cursor.position_in(bounds) else {
            return mouse::Interaction::None;
        };
        let state = tree.state.downcast_ref::<State>();
        let Some(doc_layout) = state.layout.as_ref() else {
            return mouse::Interaction::None;
        };
        if pos.x >= bounds.width - 12.0 && doc_layout.total_height > doc_layout.height {
            return mouse::Interaction::Grab;
        }
        let content_point = Point::new(pos.x, pos.y + state.scroll_y);
        let hit = hit_test(
            doc_layout,
            &self.doc.parsed,
            self.images,
            content_point,
            &state.hscroll,
        );
        match hit {
            HitInfo::Checkbox { .. } => mouse::Interaction::Pointer,
            HitInfo::Text { block, cell, disp, .. } => {
                if self.mode == ViewMode::Rich
                    && let Some(content) = self.inline_at(block, cell)
                    && content.link_at_disp(disp).is_some()
                {
                    mouse::Interaction::Pointer
                } else {
                    mouse::Interaction::Text
                }
            }
            HitInfo::None => mouse::Interaction::Text,
        }
    }
}

impl<'a, Message: 'a> From<Editor<'a, Message>> for iced::Element<'a, Message> {
    fn from(editor: Editor<'a, Message>) -> Self {
        Self::new(editor)
    }
}

// ---------------------------------------------------------------------------
// Layout helpers
// ---------------------------------------------------------------------------

impl<Message> Editor<'_, Message> {
    fn layout_params<'a>(&'a self, width: f32, height: f32) -> LayoutParams<'a> {
        LayoutParams {
            doc: self.doc,
            doc_key: self.doc_key,
            mode: self.mode,
            width,
            height,
            width_mode: self.width_mode,
            editable: self.editable,
            theme: self.theme,
            images: self.images,
            images_rev: self.images_rev,
        }
    }

    fn sync_local(&self, state: &mut State) {
        if !state.synced
            || state.doc_key != self.doc_key
            || state.props_revision != self.doc.revision
            || !Arc::ptr_eq(&state.props_source, &self.doc.source)
        {
            state.local_source = self.doc.source.clone();
            state.local_parsed = self.doc.parsed.clone();
            state.local_selection = self.selection;
            state.local_pending = self.pending_format;
            state.props_revision = self.doc.revision;
            state.props_source = self.doc.source.clone();
            state.props_selection = self.selection;
            state.props_pending = self.pending_format;
            state.doc_key = self.doc_key;
            state.synced = true;
        } else {
            if state.props_selection != self.selection {
                state.local_selection = self.selection;
                state.props_selection = self.selection;
            }
            if state.props_pending != self.pending_format {
                state.local_pending = self.pending_format;
                state.props_pending = self.pending_format;
            }
        }
    }

    fn ensure_layout(&self, state: &mut State, width: f32, height: f32) {
        if state.doc_key != self.doc_key {
            state.reset_for_doc(self.doc_key);
        }
        self.sync_local(state);
        let params = self.layout_params(width, height);
        let key = layout_key(&params);
        let revision_changed = state
            .layout
            .as_ref()
            .is_some_and(|l| l.key.revision != key.revision);
        if state.layout.as_ref().map(|l| l.key) != Some(key) {
            let new_layout = build_layout(&params);
            if state.focused
                && (revision_changed
                    || state.last_auto_scroll_revision != key.revision)
            {
                let sel = state.local_selection;
                ensure_caret_visible(state, &new_layout, &self.doc.parsed, sel);
                state.last_auto_scroll_revision = key.revision;
            }
            clamp_scroll(state, &new_layout);
            state.layout = Some(new_layout);
        }
        let _ = width;
        let _ = height;
    }

    fn inline_at(&self, block: usize, cell: Option<(usize, usize)>) -> Option<&InlineContent> {
        let parsed = &self.doc.parsed;
        let b = parsed.blocks.get(block)?;
        match &b.kind {
            BlockKind::Paragraph { content, .. } | BlockKind::Heading { content, .. } => {
                if cell.is_some() {
                    return None;
                }
                Some(content)
            }
            BlockKind::Table(table) => {
                let (row, col) = cell?;
                Some(&table.cell(row, col)?.content)
            }
            _ => None,
        }
    }

    fn item_text_len(&self, point: RichPoint) -> Option<usize> {
        let item = self.doc.parsed.item(&point)?;
        Some(match item {
            document::markdown::ItemRef::Inline(c) => c.text.len(),
            document::markdown::ItemRef::Code(m) => m.text.len(),
        })
    }

    fn clamp_rich_point(&self, mut point: RichPoint) -> Option<RichPoint> {
        let len = self.item_text_len(point)?;
        point.offset = point.offset.min(len);
        Some(point)
    }

    fn rich_display_selection(&self, parsed: &ParsedDoc) -> (RichPoint, RichPoint) {
        let (a, b) = self.selection;
        if a == b {
            let p = parsed.rich_point_for_source(a.min(self.doc.source.len()), Bias::After);
            (p, p)
        } else {
            let s = a.min(b);
            let e = a.max(b);
            let start = parsed.rich_point_for_source(s, Bias::After);
            let end = parsed.rich_point_for_source(e, Bias::Before);
            if start <= end {
                (start, end)
            } else {
                (end, start)
            }
        }
    }

    fn send_selection(
        &self,
        state: &mut State,
        shell: &mut Shell<'_, Message>,
        anchor: usize,
        head: usize,
    ) {
        state.local_selection = (anchor, head);
        state.local_pending = None;
        shell.publish((self.on_event)(EditorEvent::SelectionChanged { anchor, head }));
    }

    fn publish_edit(
        &self,
        state: &mut State,
        shell: &mut Shell<'_, Message>,
        tx: EditTransaction,
    ) {
        let after = tx.selection_after;
        if let Some(new_source) = preview_edits(&state.local_source, &tx.edits) {
            state.local_parsed = Arc::new(parse_markdown(&new_source));
            state.local_source = Arc::from(new_source);
        }
        if let Some(sel) = after {
            state.local_selection = sel;
        }
        state.local_pending = None;
        shell.publish((self.on_event)(EditorEvent::Edit(tx)));
    }

    fn request_ime(&self, state: &State, bounds: Rectangle, shell: &mut Shell<'_, Message>) {
        let ime = self.input_method(state, bounds);
        shell.request_input_method(&ime);
    }

    fn input_method<'b>(&'b self, state: &'b State, bounds: Rectangle) -> InputMethod<&'b str> {
        if !state.focused || !self.editable {
            return InputMethod::Disabled;
        }
        let Some(doc_layout) = state.layout.as_ref() else {
            return InputMethod::Disabled;
        };
        let caret = self.caret_screen_rect(state, doc_layout, bounds);
        let cursor = caret.unwrap_or(Rectangle::new(
            bounds.position(),
            Size::new(1.0, self.theme.body_size),
        ));
        InputMethod::Enabled {
            cursor,
            purpose: Purpose::Normal,
            preedit: state.preedit.as_ref().map(Preedit::as_ref),
        }
    }

    fn caret_screen_rect(
        &self,
        state: &State,
        doc_layout: &Layout,
        bounds: Rectangle,
    ) -> Option<Rectangle> {
        let head_src = self.selection.1.min(self.doc.source.len());
        match self.mode {
            ViewMode::Rich => {
                let point =
                    self.doc.parsed.rich_point_for_source(head_src, Bias::After);
                let point = self.clamp_rich_point(point)?;
                let (pos, height) = caret_in_layout(doc_layout, point)?;
                Some(Rectangle::new(
                    Point::new(
                        bounds.x + pos.x,
                        bounds.y + pos.y - state.scroll_y,
                    ),
                    Size::new(1.5, height),
                ))
            }
            ViewMode::Source => {
                let source = doc_layout.source.as_ref()?;
                let disp = source
                    .mapped
                    .disp_at_source(head_src, Bias::After)
                    .min(source.mapped.text.len());
                let caret = source.text.caret_geometry(disp);
                Some(Rectangle::new(
                    Point::new(
                        bounds.x + source.text.origin_x + caret.x,
                        bounds.y + source.text.origin_y + caret.y - state.scroll_y,
                    ),
                    Size::new(1.5, caret.height),
                ))
            }
        }
    }
}

fn clamp_scroll(state: &mut State, doc_layout: &Layout) {
    let max = (doc_layout.total_height - doc_layout.height).max(0.0);
    state.scroll_y = state.scroll_y.clamp(0.0, max);
}

fn ensure_caret_visible(
    state: &mut State,
    doc_layout: &Layout,
    parsed: &ParsedDoc,
    selection: (usize, usize),
) {
    let head_src = selection.1;
    let (caret_y, caret_h) = match (doc_layout.rich.as_ref(), doc_layout.source.as_ref()) {
        (Some(_), None) => {
            let point = parsed.rich_point_for_source(head_src, Bias::After);
            match caret_in_layout(doc_layout, point) {
                Some((pos, h)) => (pos.y, h),
                None => return,
            }
        }
        (None, Some(source)) => {
            let disp = source.mapped.disp_at_source(head_src, Bias::After);
            let caret = source.text.caret_geometry(disp);
            (source.text.origin_y + caret.y, caret.height)
        }
        _ => return,
    };
    let view_h = doc_layout.height.max(60.0);
    let margin = 28.0;
    if caret_y < state.scroll_y + margin {
        state.scroll_y = (caret_y - margin).max(0.0);
    } else if caret_y + caret_h > state.scroll_y + view_h - margin {
        state.scroll_y = caret_y + caret_h - view_h + margin;
    }
    clamp_scroll(state, doc_layout);
}

// ---------------------------------------------------------------------------
// Mouse handling
// ---------------------------------------------------------------------------

impl<Message> Editor<'_, Message> {
    fn handle_mouse(
        &self,
        state: &mut State,
        bounds: Rectangle,
        event: &mouse::Event,
        cursor: &mouse::Cursor,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        match event {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let Some(pos) = cursor.position_in(bounds) else {
                    if state.focused {
                        state.focused = false;
                        self.request_ime(state, bounds, shell);
                        shell.request_redraw();
                    }
                    return false;
                };
                // Scrollbar?
                if pos.x >= bounds.width - 14.0
                    && state
                        .layout
                        .as_ref()
                        .is_some_and(|l| l.total_height > l.height)
                {
                    let (thumb_y, thumb_h) = scrollbar_thumb(bounds, state, state.layout.as_ref().unwrap());
                    if pos.y >= thumb_y && pos.y <= thumb_y + thumb_h {
                        state.drag = Some(DragState {
                            mode: DragMode::Scrollbar,
                            rich_anchor: None,
                            source_anchor_disp: 0,
                            scroll_offset: pos.y - thumb_y,
                        });
                        state.focused = true;
                        return true;
                    } else {
                        // Jump to page position.
                        let frac = ((pos.y - thumb_h / 2.0)
                            / (bounds.height - thumb_h).max(1.0))
                            .clamp(0.0, 1.0);
                        if let Some(doc_layout) = state.layout.as_ref() {
                            let max = (doc_layout.total_height - doc_layout.height).max(0.0);
                            state.scroll_y = frac * max;
                        }
                        shell.request_redraw();
                        return true;
                    }
                }

                state.focused = true;
                state.focus_time = Instant::now();
                state.now = state.focus_time;
                state.preferred_x = None;
                shell.request_redraw();
                self.request_ime(state, bounds, shell);

                let now = Instant::now();
                let count = match &state.last_click {
                    Some(last)
                        if now.duration_since(last.at) < Duration::from_millis(400)
                            && (last.position - pos).x.hypot((last.position - pos).y) < 5.0 =>
                    {
                        (last.count + 1).min(3)
                    }
                    _ => 1,
                };
                state.last_click = Some(ClickRecord {
                    at: now,
                    position: pos,
                    count,
                });

                let Some(doc_layout) = state.layout.as_ref() else {
                    return true;
                };
                let content_point = Point::new(pos.x, pos.y + state.scroll_y);
                let hit = hit_test(
                    doc_layout,
                    &state.local_parsed,
                    self.images,
                    content_point,
                    &state.hscroll,
                );
                match hit {
                    HitInfo::Checkbox { block } => {
                        if self.editable && self.mode == ViewMode::Rich {
                            shell.publish((self.on_event)(EditorEvent::ToggleTask { block }));
                        } else {
                            shell.request_redraw();
                        }
                        return true;
                    }
                    HitInfo::Text {
                        block,
                        cell,
                        disp,
                        ..
                    } => {
                        let (point, source_pos, link) =
                            self.hit_to_point(state, doc_layout, block, cell, disp);
                        if self.mode == ViewMode::Rich
                            && (!self.editable || state.modifiers.command())
                            && let Some((dest, wiki)) = link
                        {
                            shell.publish((self.on_event)(EditorEvent::OpenLink {
                                dest,
                                wiki,
                            }));
                            return true;
                        }
                        if count >= 2 {
                            let selection = self.word_or_line_selection(
                                state,
                                doc_layout,
                                point,
                                source_pos,
                                count >= 3,
                            );
                            if let Some((a, b)) = selection {
                                self.send_selection(state, shell, a, b);
                            }
                            shell.request_redraw();
                            return true;
                        }
                        let new_sel = if state.modifiers.shift() {
                            let (anchor, _head) = state.local_selection;
                            self.selection_from_anchor_to_point(
                                state,
                                doc_layout,
                                anchor,
                                point,
                                source_pos,
                            )
                        } else {
                            (source_pos, source_pos)
                        };
                        let source_anchor_disp = if self.mode == ViewMode::Source {
                            match doc_layout.source.as_ref() {
                                Some(src) => src.mapped.disp_at_source(source_pos, Bias::After),
                                None => 0,
                            }
                        } else {
                            0
                        };
                        state.drag = Some(DragState {
                            mode: DragMode::Select,
                            rich_anchor: if self.mode == ViewMode::Rich {
                                Some(point)
                            } else {
                                None
                            },
                            source_anchor_disp,
                            scroll_offset: 0.0,
                        });
                        self.send_selection(state, shell, new_sel.0, new_sel.1);
                        shell.request_redraw();
                        true
                    }
                    HitInfo::None => {
                        // Clicking below content in edit mode places the caret
                        // at the end of the document.
                        if self.editable && self.mode == ViewMode::Rich {
                            if let Some(last) = parsed_last_editable(&state.local_parsed) {
                                let src = state
                                    .local_parsed
                                    .source_pos_for_rich_point(last)
                                    .unwrap_or(state.local_source.len());
                                self.send_selection(state, shell, src, src);
                                state.drag = Some(DragState {
                                    mode: DragMode::Select,
                                    rich_anchor: Some(last),
                                    source_anchor_disp: 0,
                                    scroll_offset: 0.0,
                                });
                            }
                        }
                        true
                    }
                }
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                let was = state.drag.take();
                if was.is_some() {
                    shell.request_redraw();
                    return true;
                }
                false
            }
            mouse::Event::CursorMoved { .. } => {
                let Some(drag) = state.drag.clone() else {
                    return false;
                };
                match drag.mode {
                    DragMode::Scrollbar => {
                        let Some(pos) = cursor.position_in(bounds) else {
                            return true;
                        };
                        if let Some(doc_layout) = state.layout.as_ref() {
                            let max = (doc_layout.total_height - doc_layout.height).max(0.0);
                            let (_, thumb_h) = scrollbar_thumb(bounds, state, doc_layout);
                            let frac = ((pos.y - drag.scroll_offset - thumb_h / 2.0)
                                / (bounds.height - thumb_h).max(1.0))
                                .clamp(-0.5, 1.5)
                                + 0.5;
                            state.scroll_y = frac.clamp(0.0, 1.0) * max;
                        }
                        shell.request_redraw();
                        true
                    }
                    DragMode::Select => {
                        let pos = cursor.position_in(bounds).or_else(|| {
                            cursor.position().map(|p| Point::new(p.x - bounds.x, p.y - bounds.y))
                        });
                        let Some(pos) = pos else {
                            return true;
                        };
                        let Some(doc_layout) = state.layout.as_ref() else {
                            return true;
                        };
                        let y = (pos.y + state.scroll_y).clamp(0.0, doc_layout.total_height);
                        let content_point = Point::new(pos.x.clamp(0.0, bounds.width), y);
                        let hit = hit_test(
                            doc_layout,
                            &state.local_parsed,
                            self.images,
                            content_point,
                            &state.hscroll,
                        );
                        let (block, cell, disp) = match hit {
                            HitInfo::Text {
                                block,
                                cell,
                                disp,
                                ..
                            } => (block, cell, disp),
                            _ => return true,
                        };
                        let (point, source_pos, _) =
                            self.hit_to_point(state, doc_layout, block, cell, disp);
                        let sel = match self.mode {
                            ViewMode::Rich => {
                                let anchor = drag.rich_anchor.unwrap_or(point);
                                rich_points_to_source(&state.local_parsed, anchor, point)
                            }
                            ViewMode::Source => {
                                let src_layout = doc_layout.source.as_ref().unwrap();
                                let disp_now = src_layout
                                    .mapped
                                    .disp_at_source(source_pos, Bias::After);
                                let (a, b) = if drag.source_anchor_disp <= disp_now {
                                    (drag.source_anchor_disp, disp_now)
                                } else {
                                    (disp_now, drag.source_anchor_disp)
                                };
                                let (s, e) = source_selection_for_disp(src_layout, a..b);
                                if drag.source_anchor_disp <= disp_now {
                                    (s, e)
                                } else {
                                    (e, s)
                                }
                            }
                        };
                        self.send_selection(state, shell, sel.0, sel.1);
                        shell.request_redraw();
                        true
                    }
                }
            }
            mouse::Event::WheelScrolled { delta } => {
                if !cursor.is_over(bounds) {
                    return false;
                }
                let (dx, dy) = match delta {
                    mouse::ScrollDelta::Lines { x, y } => (x * 44.0, y * 44.0),
                    mouse::ScrollDelta::Pixels { x, y } => (*x, *y),
                };
                let Some(doc_layout) = state.layout.as_ref() else {
                    return false;
                };
                if dx.abs() > 0.01 {
                    // Horizontal scroll over a wide code block or table.
                    if let Some(pos) = cursor.position_in(bounds) {
                        let content_point = Point::new(pos.x, pos.y + state.scroll_y);
                        if let Some(block) = hovered_scrollable_block(doc_layout, content_point) {
                            let max = block_hscroll_max(doc_layout, block);
                            if max > 0.0 {
                                let entry = state.hscroll.entry(block).or_insert(0.0);
                                *entry = (*entry - dx).clamp(0.0, max);
                                shell.request_redraw();
                                return true;
                            }
                        }
                    }
                }
                let max = (doc_layout.total_height - doc_layout.height).max(0.0);
                state.scroll_y = (state.scroll_y - dy).clamp(0.0, max);
                state.preferred_x = None;
                shell.request_redraw();
                let _ = clipboard;
                true
            }
            _ => false,
        }
    }

    /// Convert a text hit to a rich point (or source cursor), its source
    /// position, and an optional link target.
    fn hit_to_point(
        &self,
        state: &State,
        doc_layout: &Layout,
        block: usize,
        cell: Option<(usize, usize)>,
        disp: usize,
    ) -> (RichPoint, usize, Option<(String, bool)>) {
        if self.mode == ViewMode::Source {
            let source = doc_layout.source.as_ref().unwrap();
            let disp = source.mapped.snap_disp(disp, Bias::After);
            let src = source_pos_at_disp(source, disp);
            return (RichPoint::new(0, disp), src, None);
        }
        let mut point = RichPoint {
            block,
            cell,
            offset: disp,
        };
        let mut link = None;
        if let Some(item) = state.local_parsed.item(&point) {
            match item {
                document::markdown::ItemRef::Inline(content) => {
                    point.offset = snap_click_disp(content, disp);
                    link = content.link_at_disp(point.offset);
                }
                document::markdown::ItemRef::Code(mapped) => {
                    point.offset = mapped.snap_disp(disp, Bias::After);
                }
            }
        }
        let source_pos = if self.mode == ViewMode::Rich {
            if let Some(point) = clamp_point_in(&state.local_parsed, point) {
                match state.local_parsed.item(&point) {
                    Some(document::markdown::ItemRef::Inline(content))
                        if content.spans.is_empty() && content.images.is_empty() =>
                    {
                        // Empty cell: map to its content range start.
                        self.empty_cell_source_pos(state, &point)
                            .unwrap_or_else(|| {
                                state
                                    .local_parsed
                                    .source_pos_for_rich_point(point)
                                    .unwrap_or(0)
                            })
                    }
                    _ => state
                        .local_parsed
                        .source_pos_for_rich_point(point)
                        .unwrap_or(0),
                }
            } else {
                0
            }
        } else {
            0
        };
        (point, source_pos, link)
    }

    fn empty_cell_source_pos(&self, state: &State, point: &RichPoint) -> Option<usize> {
        let block = state.local_parsed.blocks.get(point.block)?;
        let BlockKind::Table(table) = &block.kind else {
            return None;
        };
        let (row, col) = point.cell?;
        let cell = table.cell(row, col)?;
        Some(cell.content_range.start)
    }

    fn selection_from_anchor_to_point(
        &self,
        state: &State,
        doc_layout: &Layout,
        anchor_src: usize,
        point: RichPoint,
        source_pos: usize,
    ) -> (usize, usize) {
        match self.mode {
            ViewMode::Rich => {
                let anchor_point = state
                    .local_parsed
                    .rich_point_for_source(anchor_src, Bias::After);
                rich_points_to_source(&state.local_parsed, anchor_point, point)
            }
            ViewMode::Source => {
                let source = doc_layout.source.as_ref().unwrap();
                let anchor_disp = source.mapped.disp_at_source(anchor_src, Bias::After);
                let head_disp = source
                    .mapped
                    .disp_at_source(source_pos, Bias::After);
                let (a, b) = if anchor_disp <= head_disp {
                    (anchor_disp, head_disp)
                } else {
                    (head_disp, anchor_disp)
                };
                let (s, e) = source_selection_for_disp(source, a..b);
                if anchor_disp <= head_disp {
                    (s, e)
                } else {
                    (e, s)
                }
            }
        }
    }

    fn word_or_line_selection(
        &self,
        state: &State,
        doc_layout: &Layout,
        point: RichPoint,
        source_pos: usize,
        line: bool,
    ) -> Option<(usize, usize)> {
        match self.mode {
            ViewMode::Source => {
                let source = doc_layout.source.as_ref()?;
                let disp = source.mapped.disp_at_source(source_pos, Bias::After);
                let text = &source.mapped.text;
                let range = if line {
                    let lines = source.text.visual_lines();
                    let (s, e) = source.text.line_bounds(&lines, disp);
                    s..e
                } else {
                    word_range_at(text, disp)
                };
                let (s, e) = source_selection_for_disp(source, range);
                Some((s, e))
            }
            ViewMode::Rich => {
                let item = state.local_parsed.item(&point)?;
                let text: &str = match item {
                    document::markdown::ItemRef::Inline(c) => &c.text,
                    document::markdown::ItemRef::Code(m) => &m.text,
                };
                let range = if line {
                    0..text.len()
                } else {
                    word_range_at(text, point.offset)
                };
                if range.is_empty() {
                    return None;
                }
                let start = RichPoint {
                    offset: range.start,
                    ..point
                };
                let end = RichPoint {
                    offset: range.end,
                    ..point
                };
                let (s, e) = rich_points_to_source(&state.local_parsed, start, end);
                Some((s, e))
            }
        }
    }
}

fn item_len_in(parsed: &ParsedDoc, point: RichPoint) -> Option<usize> {
    let item = parsed.item(&point)?;
    Some(match item {
        document::markdown::ItemRef::Inline(c) => c.text.len(),
        document::markdown::ItemRef::Code(m) => m.text.len(),
    })
}

fn clamp_point_in(parsed: &ParsedDoc, mut point: RichPoint) -> Option<RichPoint> {
    let len = item_len_in(parsed, point)?;
    point.offset = point.offset.min(len);
    Some(point)
}

fn snap_click_disp(content: &InlineContent, disp: usize) -> usize {
    let disp = disp.min(content.text.len());
    if let Some(cell) = content.cell_at_disp(disp) {
        if disp > cell.disp.start && disp < cell.disp.end {
            let left = disp - cell.disp.start;
            let right = cell.disp.end - disp;
            return if left <= right {
                cell.disp.start
            } else {
                cell.disp.end
            };
        }
    }
    disp
}

fn rich_points_to_source(
    parsed: &ParsedDoc,
    a: RichPoint,
    b: RichPoint,
) -> (usize, usize) {
    if a == b {
        let p = parsed.source_pos_for_rich_point(a).unwrap_or(0);
        return (p, p);
    }
    let (minp, maxp) = if a <= b { (a, b) } else { (b, a) };
    let (s, e) = parsed.source_selection_for_rich(RichSelection {
        anchor: minp,
        head: maxp,
    });
    if a <= b {
        (s, e)
    } else {
        (e, s)
    }
}

fn parsed_last_editable(parsed: &ParsedDoc) -> Option<RichPoint> {
    for (bi, block) in parsed.blocks.iter().enumerate().rev() {
        match &block.kind {
            BlockKind::Paragraph { content, .. }
            | BlockKind::Heading { content, .. } => {
                return Some(RichPoint::new(bi, content.text.len()));
            }
            BlockKind::Code { content, .. } => {
                return Some(RichPoint::new(bi, content.text.len()));
            }
            BlockKind::Table(table) => {
                for (row, row_data) in std::iter::once((0usize, &table.head))
                    .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    if let Some((col, cell)) = row_data.cells.iter().enumerate().last() {
                        return Some(RichPoint::cell(
                            bi,
                            row,
                            col,
                            cell.content.text.len(),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn hovered_scrollable_block(layout: &Layout, point: Point) -> Option<usize> {
    let rich = layout.rich.as_ref()?;
    rich.blocks
        .iter()
        .find(|b| {
            point.y >= b.top
                && point.y <= b.top + b.height
                && matches!(
                    b.geometry,
                    BlockGeometry::Code { .. } | BlockGeometry::Table { .. }
                )
        })
        .map(|b| b.block)
}

fn block_hscroll_max(layout: &Layout, block: usize) -> f32 {
    let Some(bb) = block_box(layout, block) else {
        return 0.0;
    };
    match &bb.geometry {
        BlockGeometry::Code { hscroll_max, .. }
        | BlockGeometry::Table { hscroll_max, .. } => *hscroll_max,
        _ => 0.0,
    }
}

fn scrollbar_thumb(bounds: Rectangle, state: &State, doc_layout: &Layout) -> (f32, f32) {
    let view_h = bounds.height.max(1.0);
    let total = doc_layout.total_height.max(view_h);
    let thumb_h = ((view_h / total) * view_h).clamp(28.0, view_h);
    let max_scroll = (total - view_h).max(0.0);
    let frac = if max_scroll > 0.0 {
        (state.scroll_y / max_scroll).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let thumb_y = frac * (view_h - thumb_h);
    (thumb_y, thumb_h)
}

// ---------------------------------------------------------------------------
// Keyboard handling
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    Home,
    End,
    DocStart,
    DocEnd,
    PageUp,
    PageDown,
}

impl<Message> Editor<'_, Message> {
    fn handle_keyboard(
        &self,
        state: &mut State,
        bounds: Rectangle,
        event: &keyboard::Event,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        let keyboard::Event::KeyPressed {
            key,
            modified_key,
            modifiers,
            text,
            ..
        } = event
        else {
            return false;
        };
        if !state.focused {
            return false;
        }
        state.now = Instant::now();

        let key_str = match key.as_ref() {
            keyboard::Key::Character(s) => Some(s.to_ascii_lowercase()),
            _ => None,
        };
        let modified_str = match modified_key.as_ref() {
            keyboard::Key::Character(s) => Some(s.to_ascii_lowercase()),
            _ => None,
        };
        let chord = key_str.or(modified_str).unwrap_or_default();

        let cmd = modifiers.command();
        let shift = modifiers.shift();

        if cmd && shift && chord == "x" {
            if self.editable && self.mode == ViewMode::Rich {
                shell.publish((self.on_event)(EditorEvent::ToggleFormat(
                    InlineFormat::Strikethrough,
                )));
            }
            return true;
        }

        if cmd {
            match chord.as_str() {
                "s" => {
                    if self.editable {
                        shell.publish((self.on_event)(EditorEvent::Save));
                    }
                    return true;
                }
                "z" => {
                    if self.editable {
                        if shift {
                            shell.publish((self.on_event)(EditorEvent::Redo));
                        } else {
                            shell.publish((self.on_event)(EditorEvent::Undo));
                        }
                    }
                    return true;
                }
                "y" => {
                    if self.editable {
                        shell.publish((self.on_event)(EditorEvent::Redo));
                    }
                    return true;
                }
                "a" => {
                    let len = state.local_source.len();
                    self.send_selection(state, shell, 0, len);
                    return true;
                }
                "c" => {
                    if let Some(text) = self.selected_text(state) {
                        clipboard.write(clipboard::Kind::Standard, text);
                    }
                    return true;
                }
                "x" => {
                    let (a, b) = state.local_selection;
                    if self.editable && a != b {
                        if let Some(text) = self.selected_text(state) {
                            clipboard.write(clipboard::Kind::Standard, text);
                        }
                        if let Some(tx) = self.delete_selection_tx(state) {
                            self.publish_edit(state, shell, tx);
                        }
                    }
                    return true;
                }
                "v" => {
                    if self.editable {
                        if let Some(contents) = clipboard.read(clipboard::Kind::Standard) {
                            if let Some(tx) = self.insert_text_tx(state, &contents) {
                                self.publish_edit(state, shell, tx);
                            }
                        }
                    }
                    return true;
                }
                "b" => {
                    if self.editable && self.mode == ViewMode::Rich {
                        shell.publish((self.on_event)(EditorEvent::ToggleFormat(
                            InlineFormat::Bold,
                        )));
                    }
                    return true;
                }
                "i" => {
                    if self.editable && self.mode == ViewMode::Rich {
                        shell.publish((self.on_event)(EditorEvent::ToggleFormat(
                            InlineFormat::Italic,
                        )));
                    }
                    return true;
                }
                "e" => {
                    if self.editable && self.mode == ViewMode::Rich {
                        shell.publish((self.on_event)(EditorEvent::ToggleFormat(
                            InlineFormat::Code,
                        )));
                    }
                    return true;
                }
                "k" => {
                    if self.editable && self.mode == ViewMode::Rich {
                        shell.publish((self.on_event)(EditorEvent::LinkRequested));
                    }
                    return true;
                }
                _ => {
                    if matches!(
                        key.as_ref(),
                        keyboard::Key::Named(key::Named::ArrowLeft)
                            | keyboard::Key::Named(key::Named::ArrowRight)
                    ) {
                        let motion = if matches!(
                            key.as_ref(),
                            keyboard::Key::Named(key::Named::ArrowLeft)
                        ) {
                            Motion::WordLeft
                        } else {
                            Motion::WordRight
                        };
                        self.apply_motion(state, bounds, motion, shift, shell);
                        return true;
                    }
                    if matches!(
                        key.as_ref(),
                        keyboard::Key::Named(key::Named::Home)
                            | keyboard::Key::Named(key::Named::End)
                    ) {
                        let motion = if matches!(
                            key.as_ref(),
                            keyboard::Key::Named(key::Named::Home)
                        ) {
                            Motion::DocStart
                        } else {
                            Motion::DocEnd
                        };
                        self.apply_motion(state, bounds, motion, shift, shell);
                        return true;
                    }
                    return false;
                }
            }
        }

        match key.as_ref() {
            keyboard::Key::Named(key::Named::Backspace) => {
                if self.editable {
                    if let Some(tx) = self.backspace_tx(state) {
                        self.publish_edit(state, shell, tx);
                    } else if state.local_selection.0 == state.local_selection.1 {
                        if let Some(prev) = self.fallback_backspace_point(state) {
                            let (a, b) = rich_points_to_source(
                                &state.local_parsed,
                                prev,
                                prev,
                            );
                            self.send_selection(state, shell, a, b);
                        }
                    }
                    state.preferred_x = None;
                    shell.request_redraw();
                }
                true
            }
            keyboard::Key::Named(key::Named::Delete) => {
                if self.editable {
                    if let Some(tx) = self.delete_forward_tx(state) {
                        self.publish_edit(state, shell, tx);
                    } else if state.local_selection.0 == state.local_selection.1 {
                        if let Some(next) = self.fallback_delete_point(state) {
                            let (a, b) = rich_points_to_source(
                                &state.local_parsed,
                                next,
                                next,
                            );
                            self.send_selection(state, shell, a, b);
                        }
                    }
                    state.preferred_x = None;
                    shell.request_redraw();
                }
                true
            }
            keyboard::Key::Named(key::Named::Enter) => {
                if self.editable {
                    let (a, b) = state.local_selection;
                    let tx = match self.mode {
                        ViewMode::Rich => {
                            let ops = Ops::new(&state.local_source, &state.local_parsed);
                            document::markdown::ops::rich_enter(&ops, a, b, shift)
                        }
                        ViewMode::Source => {
                            let ops = Ops::new(&state.local_source, &state.local_parsed);
                            document::markdown::ops::source_enter(&ops, a, b)
                        }
                    };
                    if let Some(tx) = tx {
                        self.publish_edit(state, shell, tx);
                    }
                    state.preferred_x = None;
                    shell.request_redraw();
                }
                true
            }
            keyboard::Key::Named(key::Named::Tab) => {
                if !self.editable {
                    return false;
                }
                match self.mode {
                    ViewMode::Rich => {
                        let Some(target) = self.table_tab_target(state, shift) else {
                            return false;
                        };
                        if let Some(src) = state.local_parsed.source_pos_for_rich_point(target) {
                            self.send_selection(state, shell, src, src);
                        }
                    }
                    ViewMode::Source if shift => return false,
                    ViewMode::Source => {
                        if let Some(tx) = self.insert_text_tx(state, "    ") {
                            self.publish_edit(state, shell, tx);
                        }
                    }
                }
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::Escape) => {
                state.focused = false;
                state.preedit = None;
                self.request_ime(state, bounds, shell);
                shell.publish((self.on_event)(EditorEvent::Blur));
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(named) => {
                let motion = match named {
                    key::Named::ArrowLeft => Some(Motion::Left),
                    key::Named::ArrowRight => Some(Motion::Right),
                    key::Named::ArrowUp => Some(Motion::Up),
                    key::Named::ArrowDown => Some(Motion::Down),
                    key::Named::Home => Some(Motion::Home),
                    key::Named::End => Some(Motion::End),
                    key::Named::PageUp => Some(Motion::PageUp),
                    key::Named::PageDown => Some(Motion::PageDown),
                    key::Named::Space => None,
                    _ => None,
                };
                if let Some(motion) = motion {
                    self.apply_motion(state, bounds, motion, shift, shell);
                    return true;
                }
                if matches!(named, key::Named::Space) && self.editable {
                    if let Some(tx) = self.insert_text_tx(state, " ") {
                        self.publish_edit(state, shell, tx);
                    }
                    return true;
                }
                false
            }
            _ => {
                if let Some(text) = text {
                    if self.editable && !text.is_empty() {
                        let filtered: String = text
                            .chars()
                            .filter(|c| !c.is_control() || *c == '\t')
                            .collect();
                        if !filtered.is_empty() {
                            if let Some(tx) = self.insert_text_tx(state, &filtered) {
                                self.publish_edit(state, shell, tx);
                                state.preferred_x = None;
                                shell.request_redraw();
                            }
                        }
                    }
                    return true;
                }
                false
            }
        }
    }

    fn handle_ime(
        &self,
        state: &mut State,
        bounds: Rectangle,
        event: &input_method::Event,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        match event {
            input_method::Event::Opened | input_method::Event::Closed => {
                state.preedit = Some(Preedit {
                    content: String::new(),
                    selection: None,
                    text_size: Some(Pixels(self.theme.body_size)),
                });
                self.request_ime(state, bounds, shell);
                shell.request_redraw();
                true
            }
            input_method::Event::Preedit(content, selection) => {
                state.preedit = Some(Preedit {
                    content: content.clone(),
                    selection: selection.clone(),
                    text_size: Some(Pixels(self.theme.body_size)),
                });
                self.request_ime(state, bounds, shell);
                shell.request_redraw();
                true
            }
            input_method::Event::Commit(content) => {
                state.preedit = None;
                if !content.is_empty() {
                    if let Some(tx) = self.insert_text_tx(state, content) {
                        self.publish_edit(state, shell, tx);
                    }
                }
                self.request_ime(state, bounds, shell);
                shell.request_redraw();
                true
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Editing transactions computed by the widget
// ---------------------------------------------------------------------------

impl<Message> Editor<'_, Message> {
    fn insert_text_tx(&self, state: &State, text: &str) -> Option<EditTransaction> {
        let ops = Ops::new(&state.local_source, &state.local_parsed);
        let (a, b) = state.local_selection;
        match self.mode {
            ViewMode::Rich => document::markdown::ops::rich_insert(
                &ops,
                a,
                b,
                text,
                state.local_pending,
            ),
            ViewMode::Source => {
                document::markdown::ops::source_insert(&ops, a, b, text)
            }
        }
    }

    fn backspace_tx(&self, state: &State) -> Option<EditTransaction> {
        let ops = Ops::new(&state.local_source, &state.local_parsed);
        let (a, b) = state.local_selection;
        match self.mode {
            ViewMode::Rich => {
                document::markdown::ops::rich_delete_backward(&ops, a, b)
            }
            ViewMode::Source => {
                document::markdown::ops::source_backspace(&ops, a, b)
            }
        }
    }

    fn delete_forward_tx(&self, state: &State) -> Option<EditTransaction> {
        let ops = Ops::new(&state.local_source, &state.local_parsed);
        let (a, b) = state.local_selection;
        match self.mode {
            ViewMode::Rich => {
                document::markdown::ops::rich_delete_forward(&ops, a, b)
            }
            ViewMode::Source => {
                document::markdown::ops::source_delete_forward(&ops, a, b)
            }
        }
    }

    fn delete_selection_tx(&self, state: &State) -> Option<EditTransaction> {
        let ops = Ops::new(&state.local_source, &state.local_parsed);
        let (a, b) = state.local_selection;
        match self.mode {
            ViewMode::Rich => {
                if a == b {
                    None
                } else {
                    document::markdown::ops::rich_delete_backward(&ops, a, b)
                }
            }
            ViewMode::Source => {
                document::markdown::ops::source_backspace(&ops, a, b)
            }
        }
    }

    fn fallback_backspace_point(&self, state: &State) -> Option<RichPoint> {
        if self.mode != ViewMode::Rich {
            return None;
        }
        let head = state
            .local_parsed
            .rich_point_for_source(state.local_selection.1, Bias::After);
        let point = clamp_point_in(&state.local_parsed, head)?;
        if point.offset > 0 || state.local_parsed.item(&point).is_none() {
            return None;
        }
        document::markdown::ops::rich_prev_item_end(&state.local_parsed, point)
    }

    fn fallback_delete_point(&self, state: &State) -> Option<RichPoint> {
        if self.mode != ViewMode::Rich {
            return None;
        }
        let head = state
            .local_parsed
            .rich_point_for_source(state.local_selection.1, Bias::After);
        let point = clamp_point_in(&state.local_parsed, head)?;
        let len = item_len_in(&state.local_parsed, point)?;
        if point.offset < len {
            return None;
        }
        document::markdown::ops::rich_next_item_start(&state.local_parsed, point)
    }

    fn table_tab_target(&self, state: &State, shift: bool) -> Option<RichPoint> {
        let head = state
            .local_parsed
            .rich_point_for_source(state.local_selection.1, Bias::After);
        let (row, col) = head.cell?;
        let block = state.local_parsed.blocks.get(head.block)?;
        let BlockKind::Table(table) = &block.kind else {
            return None;
        };
        let rows = table.row_count();
        let cols = table.column_count();
        if rows == 0 || cols == 0 {
            return None;
        }
        let mut idx = row * cols + col;
        if shift {
            if idx == 0 {
                return None;
            }
            idx -= 1;
        } else {
            idx += 1;
            if idx >= rows * cols {
                return None;
            }
        }
        let r = idx / cols;
        let c = idx % cols;
        let len = table.cell(r, c).map(|cell| cell.content.text.len())?;
        Some(RichPoint::cell(head.block, r, c, len))
    }

    fn selected_text(&self, state: &State) -> Option<String> {
        let len = state.local_source.len();
        let a = state.local_selection.0.min(len);
        let b = state.local_selection.1.min(len);
        let (a, b) = (a.min(b), a.max(b));
        if a == b {
            return None;
        }
        match self.mode {
            ViewMode::Source => Some(state.local_source[a..b].to_owned()),
            ViewMode::Rich => {
                let start = state
                    .local_parsed
                    .rich_point_for_source(a, Bias::After);
                let end = state
                    .local_parsed
                    .rich_point_for_source(b, Bias::Before);
                let (start, end) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                let mut out = String::new();
                let parsed = &*state.local_parsed;
                let mut prev_table: Option<usize> = None;
                let mut prev_row: Option<usize> = None;
                for (bi, block) in parsed.blocks.iter().enumerate() {
                    let items: Vec<(Option<(usize, usize)>, &str)> = match &block.kind {
                        BlockKind::Paragraph { content, .. }
                        | BlockKind::Heading { content, .. } => {
                            vec![(None, content.text.as_str())]
                        }
                        BlockKind::Code { content, .. } => {
                            vec![(None, content.text.as_str())]
                        }
                        BlockKind::Table(table) => {
                            let mut v = Vec::new();
                            for (row, row_data) in std::iter::once((0usize, &table.head))
                                .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
                            {
                                for (col, cell) in row_data.cells.iter().enumerate() {
                                    v.push((
                                        Some((row, col)),
                                        cell.content.text.as_str(),
                                    ));
                                }
                            }
                            v
                        }
                        _ => continue,
                    };
                    for (cell, text) in items {
                        let item_start = RichPoint {
                            block: bi,
                            cell,
                            offset: 0,
                        };
                        let item_end = RichPoint {
                            block: bi,
                            cell,
                            offset: text.len(),
                        };
                        if item_end <= start || item_start >= end {
                            continue;
                        }
                        let from = if item_start < start && start.cell == cell && start.block == bi {
                            start.offset.min(text.len())
                        } else {
                            0
                        };
                        let to = if item_start < end && end.cell == cell && end.block == bi {
                            end.offset.min(text.len())
                        } else {
                            text.len()
                        };
                        if from >= to && !(item_start >= start && item_end <= end) {
                            continue;
                        }
                        if !out.is_empty() {
                            if Some(bi) == prev_table {
                                if cell.map(|(r, _)| r) == prev_row {
                                    out.push('\t');
                                } else {
                                    out.push('\n');
                                }
                            } else {
                                out.push('\n');
                            }
                        }
                        if from < to {
                            out.push_str(&text[from..to]);
                        }
                        if matches!(block.kind, BlockKind::Table(_)) {
                            prev_table = Some(bi);
                            prev_row = cell.map(|(r, _)| r);
                        } else {
                            prev_table = None;
                            prev_row = None;
                        }
                    }
                }
                if out.is_empty() { None } else { Some(out) }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Motion
// ---------------------------------------------------------------------------

impl<Message> Editor<'_, Message> {
    fn apply_motion(
        &self,
        state: &mut State,
        bounds: Rectangle,
        motion: Motion,
        extend: bool,
        shell: &mut Shell<'_, Message>,
    ) {
        let Some(doc_layout) = state.layout.as_ref() else {
            return;
        };
        state.preferred_x = None;
        let (anchor, head) = state.local_selection;
        let new_selection = match self.mode {
            ViewMode::Rich => {
                let parsed: &ParsedDoc = &state.local_parsed;
                let head_point = parsed.rich_point_for_source(head, Bias::After);
                let Some(head_point) = clamp_point_in(parsed, head_point) else {
                    return;
                };
                let (new_point, pref_abs) =
                    match rich_move(parsed, doc_layout, head_point, motion, state) {
                        Some(v) => v,
                        None => (head_point, None),
                    };
                if let Some(x) = pref_abs {
                    state.preferred_x = Some(x);
                }
                if extend {
                    let anchor_point = parsed.rich_point_for_source(anchor, Bias::After);
                    let anchor_point = clamp_point_in(parsed, anchor_point).unwrap_or(new_point);
                    rich_points_to_source(parsed, anchor_point, new_point)
                } else {
                    let src = parsed
                        .source_pos_for_rich_point(new_point)
                        .unwrap_or(head);
                    (src, src)
                }
            }
            ViewMode::Source => {
                let Some(source) = doc_layout.source.as_ref() else {
                    return;
                };
                let head_disp = source.mapped.disp_at_source(head, Bias::After);
                let (new_disp, pref_abs) =
                    match source_move(source, head_disp, motion, state, doc_layout.height) {
                        Some(v) => v,
                        None => (head_disp, None),
                    };
                if let Some(x) = pref_abs {
                    state.preferred_x = Some(x);
                }
                if extend {
                    let new_src = source_pos_at_disp(source, new_disp);
                    (anchor, new_src)
                } else {
                    let new_src = source_pos_at_disp(source, new_disp);
                    (new_src, new_src)
                }
            }
        };
        let (a, b) = new_selection;
        // Auto-scroll the caret into view immediately.
        let head_src = b;
        match doc_layout.rich.as_ref() {
            Some(_) => {
                let point = state
                    .local_parsed
                    .rich_point_for_source(head_src, Bias::After);
                if let Some(point) = clamp_point_in(&state.local_parsed, point) {
                    if let Some((pos, h)) = caret_in_layout(doc_layout, point) {
                        scroll_to_y(state, pos.y, h, doc_layout.height);
                    }
                }
            }
            None => {
                if let Some(source) = doc_layout.source.as_ref() {
                    let disp = source.mapped.disp_at_source(head_src, Bias::After);
                    let caret = source.text.caret_geometry(disp);
                    let y = source.text.origin_y + caret.y;
                    scroll_to_y(state, y, caret.height, doc_layout.height);
                }
            }
        }
        let _ = bounds;
        self.send_selection(state, shell, a, b);
        shell.request_redraw();
    }
}

fn scroll_to_y(state: &mut State, y: f32, height: f32, view_h: f32) {
    let margin = 28.0;
    if y < state.scroll_y + margin {
        state.scroll_y = (y - margin).max(0.0);
    } else if y + height > state.scroll_y + view_h - margin {
        state.scroll_y = y + height - view_h + margin;
    }
}

fn motion_for_lines(
    motion: Motion,
    viewport_h: f32,
    line_height: f32,
) -> Option<isize> {
    match motion {
        Motion::Up => Some(-1),
        Motion::Down => Some(1),
        Motion::PageUp => Some(-((viewport_h / (line_height * 1.4)).floor() as isize).max(3)),
        Motion::PageDown => Some(((viewport_h / (line_height * 1.4)).floor() as isize).max(3)),
        _ => None,
    }
}

fn rich_move(
    parsed: &ParsedDoc,
    doc_layout: &Layout,
    point: RichPoint,
    motion: Motion,
    state: &State,
) -> Option<(RichPoint, Option<f32>)> {
    let item = parsed.item(&point)?;
    let len = match item {
        document::markdown::ItemRef::Inline(c) => c.text.len(),
        document::markdown::ItemRef::Code(m) => m.text.len(),
    };
    let text: &str = match item {
        document::markdown::ItemRef::Inline(c) => &c.text,
        document::markdown::ItemRef::Code(m) => &m.text,
    };
    let offset = point.offset.min(len);
    let mut new_point = point;
    new_point.offset = offset;
    let mut pref_abs = None;

    match motion {
        Motion::Left => {
            if offset > 0 {
                new_point.offset = prev_grapheme(text, offset);
            } else if let Some(prev) =
                document::markdown::ops::rich_prev_item_end(parsed, point)
            {
                new_point = prev;
            }
        }
        Motion::Right => {
            if offset < len {
                new_point.offset = next_grapheme(text, offset);
            } else if let Some(next) =
                document::markdown::ops::rich_next_item_start(parsed, point)
            {
                new_point = next;
            }
        }
        Motion::WordLeft => {
            if offset > 0 {
                new_point.offset = word_left(text, offset);
            } else if let Some(prev) =
                document::markdown::ops::rich_prev_item_end(parsed, point)
            {
                new_point = prev;
            }
        }
        Motion::WordRight => {
            if offset < len {
                new_point.offset = word_right(text, offset);
            } else if let Some(next) =
                document::markdown::ops::rich_next_item_start(parsed, point)
            {
                new_point = next;
            }
        }
        Motion::Home => {
            if let Some(core) = text_core_for(doc_layout, point.block, point.cell) {
                let lines = core.visual_lines();
                let (s, _) = core.line_bounds(&lines, offset);
                new_point.offset = s;
            } else {
                new_point.offset = 0;
            }
        }
        Motion::End => {
            if let Some(core) = text_core_for(doc_layout, point.block, point.cell) {
                let lines = core.visual_lines();
                let (_, e) = core.line_bounds(&lines, offset);
                new_point.offset = e;
            } else {
                new_point.offset = len;
            }
        }
        Motion::DocStart => {
            return first_editable_point(parsed).map(|p| (p, None));
        }
        Motion::DocEnd => {
            return parsed_last_editable(parsed).map(|p| (p, None));
        }
        Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => {
            let delta = motion_for_lines(motion, doc_layout.height, 24.0)?;
            if let Some(core) = text_core_for(doc_layout, point.block, point.cell) {
                let lines = core.visual_lines();
                let pref_rel = state.preferred_x.map(|x| x - core.origin_x);
                let cur_abs = core.origin_x + core.caret_geometry(offset).x;
                if let Some((disp, x_rel)) =
                    core.move_vertical(&lines, offset, delta, pref_rel)
                {
                    new_point.offset = disp;
                    pref_abs = Some(core.origin_x + x_rel);
                    let _ = cur_abs;
                } else {
                    // Move to the sibling item in the motion direction.
                    let dir = delta.signum();
                    let target = if dir < 0 {
                        let mut p = point;
                        for _ in 0..delta.unsigned_abs() {
                            p = document::markdown::ops::rich_prev_item_end(parsed, p)?;
                        }
                        p
                    } else {
                        let mut p = point;
                        for _ in 0..delta.unsigned_abs() {
                            p = document::markdown::ops::rich_next_item_start(parsed, p)?;
                        }
                        p
                    };
                    if let Some(core2) =
                        text_core_for(doc_layout, target.block, target.cell)
                    {
                        let lines2 = core2.visual_lines();
                        let x_abs = state.preferred_x.unwrap_or(cur_abs);
                        let x_rel = x_abs - core2.origin_x;
                        let line = if dir < 0 {
                            lines2.last()?
                        } else {
                            lines2.first()?
                        };
                        let disp = if line.synthetic {
                            core2.text_len
                        } else {
                            core2
                                .hit_point(x_rel.max(0.0), line.top + line.height / 2.0)
                                .unwrap_or(0)
                        };
                        new_point = RichPoint {
                            offset: disp,
                            ..target
                        };
                        pref_abs = Some(x_abs);
                    }
                }
            }
        }
    }
    Some((new_point, pref_abs))
}

fn source_move(
    source: &layout::SourceLayout,
    disp: usize,
    motion: Motion,
    state: &State,
    viewport_h: f32,
) -> Option<(usize, Option<f32>)> {
    let text = source.text.visual_lines();
    let text_len = source.mapped.text.len();
    let text_str = &source.mapped.text;
    let offset = disp.min(text_len);
    let mut new_disp = offset;
    let mut pref_abs = None;
    match motion {
        Motion::Left => {
            new_disp = prev_grapheme(text_str, offset);
        }
        Motion::Right => {
            new_disp = next_grapheme(text_str, offset);
        }
        Motion::WordLeft => {
            new_disp = word_left(text_str, offset);
        }
        Motion::WordRight => {
            new_disp = word_right(text_str, offset);
        }
        Motion::Home => {
            let (s, _) = source.text.line_bounds(&text, offset);
            new_disp = s;
        }
        Motion::End => {
            let (_, e) = source.text.line_bounds(&text, offset);
            new_disp = e;
        }
        Motion::DocStart => new_disp = 0,
        Motion::DocEnd => new_disp = text_len,
        Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => {
            let delta = motion_for_lines(motion, viewport_h, 21.0)?;
            let pref_rel = state
                .preferred_x
                .map(|x| x - source.text.origin_x);
            let current = source.text.caret_geometry(offset);
            if let Some((d, x_rel)) =
                source.text.move_vertical(&text, offset, delta, pref_rel)
            {
                new_disp = d;
                pref_abs = Some(source.text.origin_x + x_rel);
                let _ = current;
            }
        }
    }
    Some((new_disp, pref_abs))
}

fn first_editable_point(parsed: &ParsedDoc) -> Option<RichPoint> {
    for (bi, block) in parsed.blocks.iter().enumerate() {
        match &block.kind {
            BlockKind::Paragraph { .. } | BlockKind::Heading { .. } | BlockKind::Code { .. } => {
                return Some(RichPoint::new(bi, 0));
            }
            BlockKind::Table(table) => {
                if table.head.cells.first().is_some() {
                    return Some(RichPoint::cell(bi, 0, 0, 0));
                }
                if let Some(row) = table.rows.first() {
                    if row.cells.first().is_some() {
                        return Some(RichPoint::cell(bi, 1, 0, 0));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn prev_grapheme(text: &str, pos: usize) -> usize {
    text[..pos]
        .grapheme_indices(true)
        .next_back()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn next_grapheme(text: &str, pos: usize) -> usize {
    text[pos..]
        .grapheme_indices(true)
        .next()
        .map(|(i, g)| pos + i + g.len())
        .unwrap_or(pos)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_left(text: &str, pos: usize) -> usize {
    let mut idx = pos;
    let graphemes: Vec<(usize, &str)> = text[..pos].grapheme_indices(true).collect();
    let mut i = graphemes.len();
    while i > 0 {
        let (start, g) = graphemes[i - 1];
        if g.chars().all(|c| c.is_whitespace()) {
            idx = start;
            i -= 1;
        } else {
            break;
        }
    }
    let mut moved = false;
    while i > 0 {
        let (start, g) = graphemes[i - 1];
        if g.chars().all(is_word_char) {
            idx = start;
            i -= 1;
            moved = true;
        } else {
            break;
        }
    }
    if !moved && i > 0 {
        idx = graphemes[i - 1].0;
    }
    idx
}

fn word_right(text: &str, pos: usize) -> usize {
    let mut idx = pos;
    let graphemes: Vec<(usize, &str)> = text[pos..].grapheme_indices(true).collect();
    let mut i = 0usize;
    while i < graphemes.len() {
        let (start, g) = graphemes[i];
        if g.chars().all(|c| c.is_whitespace()) {
            idx = pos + start + g.len();
            i += 1;
        } else {
            break;
        }
    }
    let mut moved = false;
    while i < graphemes.len() {
        let (start, g) = graphemes[i];
        if g.chars().all(is_word_char) {
            idx = pos + start + g.len();
            i += 1;
            moved = true;
        } else {
            break;
        }
    }
    if !moved && i < graphemes.len() {
        let (start, g) = graphemes[i];
        idx = pos + start + g.len();
    }
    idx
}

fn word_range_at(text: &str, pos: usize) -> Range<usize> {
    let pos = pos.min(text.len());
    let graphemes: Vec<(usize, &str)> = text.grapheme_indices(true).collect();
    if graphemes.is_empty() {
        return 0..0;
    }
    // Find the grapheme at or before pos.
    let mut idx = graphemes
        .iter()
        .position(|(i, _)| *i >= pos)
        .unwrap_or(graphemes.len());
    if idx == graphemes.len() {
        idx = graphemes.len() - 1;
    } else if graphemes[idx].0 > pos && idx > 0 {
        idx -= 1;
    }
    let classify = |g: &str| -> u8 {
        if g.chars().all(|c| c.is_whitespace()) {
            0
        } else if g.chars().all(is_word_char) {
            1
        } else {
            2
        }
    };
    let class = classify(graphemes[idx].1);
    let mut start = graphemes[idx].0;
    let mut end = start + graphemes[idx].1.len();
    let mut i = idx;
    while i > 0 && classify(graphemes[i - 1].1) == class {
        i -= 1;
        start = graphemes[i].0;
    }
    let mut j = idx + 1;
    while j < graphemes.len() && classify(graphemes[j].1) == class {
        let (s, g) = graphemes[j];
        end = s + g.len();
        j += 1;
    }
    start..end
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

impl<Message> Editor<'_, Message> {
    fn draw_document(
        &self,
        renderer: &mut iced::Renderer,
        bounds: Rectangle,
        visible: Rectangle,
        state: &State,
        doc_layout: &Layout,
    ) {
        let scroll_y = state.scroll_y;
        match (doc_layout.rich.as_ref(), doc_layout.source.as_ref()) {
            (Some(rich), None) => {
                let (sel_start, sel_end) = self.rich_display_selection(&self.doc.parsed);
                for block in &rich.blocks {
                    let screen_top = bounds.y + block.top - scroll_y;
                    if screen_top + block.height < visible.y
                        || screen_top > visible.y + visible.height
                    {
                        continue;
                    }
                    self.draw_block(
                        renderer,
                        bounds,
                        visible,
                        state,
                        doc_layout,
                        rich,
                        block,
                        screen_top,
                        sel_start,
                        sel_end,
                    );
                }
                // Caret.
                if self.editable
                    && state.focused
                    && state.blink_visible()
                    && self.selection.0 == self.selection.1
                {
                    let head = self.selection.1;
                    let point = self
                        .doc
                        .parsed
                        .rich_point_for_source(head, Bias::After);
                    if let Some(point) = self.clamp_rich_point(point) {
                        if let Some((pos, height)) = caret_in_layout(doc_layout, point) {
                            let rect = Rectangle::new(
                                Point::new(
                                    bounds.x + pos.x,
                                    bounds.y + pos.y - scroll_y,
                                ),
                                Size::new(1.6, height),
                            );
                            if let Some(clipped) = rect.intersection(&visible) {
                                renderer.fill_quad(
                                    Quad {
                                        bounds: clipped,
                                        ..Quad::default()
                                    },
                                    Background::Color(self.theme.text),
                                );
                            }
                        }
                    }
                }
            }
            (None, Some(source)) => {
                self.draw_source(renderer, bounds, visible, state, source);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_block(
        &self,
        renderer: &mut iced::Renderer,
        bounds: Rectangle,
        visible: Rectangle,
        state: &State,
        doc_layout: &Layout,
        rich: &layout::RichLayout,
        block: &BlockBox,
        screen_top: f32,
        sel_start: RichPoint,
        sel_end: RichPoint,
    ) {
        let theme = self.theme;
        let origin = Point::new(bounds.x, bounds.y - state.scroll_y);

        // Quote bars.
        for bar in &block.quote_bars {
            let rect = Rectangle::new(
                Point::new(origin.x + bar.x, origin.y + bar.y),
                bar.size(),
            );
            renderer.fill_quad(
                Quad {
                    bounds: rect,
                    ..Quad::default()
                },
                Background::Color(theme.quote_bar),
            );
        }

        // List markers.
        if let Some(marker) = &block.list_marker {
            match &marker.kind {
                MarkerKind::Task(checked) => {
                    if let Some(cb) = marker.checkbox {
                        let rect = Rectangle::new(
                            Point::new(origin.x + cb.rect.x, origin.y + cb.rect.y),
                            cb.rect.size(),
                        );
                        let border = Border {
                            color: if *checked {
                                theme.checkbox_fill
                            } else {
                                theme.checkbox_border
                            },
                            width: 1.4,
                            radius: 3.5.into(),
                        };
                        renderer.fill_quad(
                            Quad {
                                bounds: rect,
                                border,
                                ..Quad::default()
                            },
                            Background::Color(if *checked {
                                theme.checkbox_fill
                            } else {
                                Color::TRANSPARENT
                            }),
                        );
                        if *checked {
                            let icon = <iced::Renderer as TextRenderer>::CHECKMARK_ICON;
                            let font = <iced::Renderer as TextRenderer>::ICON_FONT;
                            let text = CoreText {
                                content: icon.to_string(),
                                bounds: Size::new(rect.width, rect.height),
                                size: Pixels(11.0),
                                line_height: LineHeight::Absolute(Pixels(15.0)),
                                font,
                                align_x: TextAlignment::Center,
                                align_y: VerticalAlign::Center,
                                shaping: Shaping::Advanced,
                                wrapping: Wrapping::None,
                            };
                            renderer.fill_text(
                                text,
                                rect.center(),
                                Color::WHITE,
                                rect,
                            );
                        }
                    }
                }
                MarkerKind::Bullet(symbol) => {
                    let text = CoreText {
                        content: (*symbol).to_string(),
                        bounds: Size::new(18.0, 24.0),
                        size: Pixels(15.0),
                        line_height: LineHeight::Relative(1.4),
                        font: theme.ui_font,
                        align_x: TextAlignment::Center,
                        align_y: VerticalAlign::Top,
                        shaping: Shaping::Advanced,
                        wrapping: Wrapping::None,
                    };
                    renderer.fill_text(
                        text,
                        Point::new(
                            origin.x + marker.x + 8.0,
                            origin.y + marker.y + 2.0,
                        ),
                        theme.muted,
                        visible,
                    );
                }
                MarkerKind::Ordered(label, _) => {
                    let text = CoreText {
                        content: label.clone(),
                        bounds: Size::new(20.0, 24.0),
                        size: Pixels(14.5),
                        line_height: LineHeight::Relative(1.4),
                        font: theme.ui_font,
                        align_x: TextAlignment::Right,
                        align_y: VerticalAlign::Top,
                        shaping: Shaping::Advanced,
                        wrapping: Wrapping::None,
                    };
                    renderer.fill_text(
                        text,
                        Point::new(
                            origin.x + marker.x + 16.0,
                            origin.y + marker.y + 1.0,
                        ),
                        theme.muted,
                        visible,
                    );
                }
            }
        }

        match &block.geometry {
            BlockGeometry::Paragraph { text, placeholder } => {
                if *placeholder {
                    if self.editable {
                        let hint = CoreText {
                            content: self.placeholder.to_owned(),
                            bounds: Size::new(400.0, text.line_height),
                            size: Pixels(theme.body_size),
                            line_height: LineHeight::Relative(1.4),
                            font: theme.ui_font,
                            align_x: TextAlignment::Default,
                            align_y: VerticalAlign::Top,
                            shaping: Shaping::Advanced,
                            wrapping: Wrapping::None,
                        };
                        renderer.fill_text(
                            hint,
                            Point::new(
                                origin.x + text.origin_x,
                                origin.y + text.origin_y,
                            ),
                            theme.muted,
                            visible,
                        );
                    }
                    return;
                }
                self.draw_inline_text(
                    renderer,
                    origin,
                    visible,
                    theme,
                    text,
                    block.block,
                    None,
                    &self.doc.parsed,
                    0.0,
                    &|_p| {
                        selection_range_for_item(
                            &self.doc.parsed,
                            sel_start,
                            sel_end,
                            block.block,
                            None,
                        )
                    },
                );
            }
            BlockGeometry::Heading { text, .. } => {
                self.draw_inline_text(
                    renderer,
                    origin,
                    visible,
                    theme,
                    text,
                    block.block,
                    None,
                    &self.doc.parsed,
                    0.0,
                    &|_p| {
                        selection_range_for_item(
                            &self.doc.parsed,
                            sel_start,
                            sel_end,
                            block.block,
                            None,
                        )
                    },
                );
            }
            BlockGeometry::Code {
                text,
                box_rect,
                header_height,
                info,
                hscroll_max,
                inner_width,
                ..
            } => {
                let hs = state.hscroll.get(&block.block).copied().unwrap_or(0.0);
                let box_screen = Rectangle::new(
                    Point::new(origin.x + box_rect.x, origin.y + box_rect.y),
                    box_rect.size(),
                );
                renderer.fill_quad(
                    Quad {
                        bounds: box_screen,
                        border: Border {
                            color: theme.border,
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Quad::default()
                    },
                    Background::Color(theme.code_bg),
                );
                if block.height > 0.0 && *hscroll_max > 0.0 {
                    let visible_w = box_screen.width.min(rich.column_width);
                    let clip_box = Rectangle::new(
                        box_screen.position(),
                        Size::new(visible_w, box_screen.height),
                    );
                    self.draw_code_text(
                        renderer,
                        origin,
                        clip_box,
                        text,
                        hs,
                        sel_start,
                        sel_end,
                        block.block,
                    );
                    self.draw_hscrollbar(
                        renderer,
                        &Rectangle::new(
                            Point::new(box_screen.x + 6.0, box_screen.y + box_screen.height - 8.0),
                            Size::new((visible_w - 12.0).max(10.0), 4.0),
                        ),
                        hs,
                        *hscroll_max,
                        text.min_width,
                    );
                } else {
                    let clip_box = Rectangle::new(
                        box_screen.position(),
                        box_screen.size(),
                    );
                    self.draw_code_text(
                        renderer,
                        origin,
                        clip_box,
                        text,
                        hs,
                        sel_start,
                        sel_end,
                        block.block,
                    );
                }
                if !info.is_empty() {
                    let label = CoreText {
                        content: info.clone(),
                        bounds: Size::new(300.0, 18.0),
                        size: Pixels(11.0),
                        line_height: LineHeight::Relative(1.4),
                        font: theme.mono_font,
                        align_x: TextAlignment::Default,
                        align_y: VerticalAlign::Top,
                        shaping: Shaping::Advanced,
                        wrapping: Wrapping::None,
                    };
                    renderer.fill_text(
                        label,
                        Point::new(box_screen.x + 14.0, box_screen.y + 6.0),
                        theme.muted,
                        box_screen,
                    );
                }
                let _ = (header_height, inner_width);
            }
            BlockGeometry::Table {
                cells,
                rows,
                columns,
                box_rect,
                hscroll_max,
                ..
            } => {
                let hs = state.hscroll.get(&block.block).copied().unwrap_or(0.0);
                let visible_w = rich
                    .column_width
                    .min(box_rect.width)
                    .max(40.0);
                let box_screen = Rectangle::new(
                    Point::new(origin.x + box_rect.x, origin.y + box_rect.y),
                    Size::new(visible_w, box_rect.height),
                );
                {
                    // Header background.
                    if let Some(head) = rows.first() {
                        let rect = Rectangle::new(
                            Point::new(
                                box_screen.x,
                                origin.y + head.y,
                            ),
                            Size::new(columns.iter().sum::<f32>(), head.height),
                        );
                        if let Some(clipped) = rect.intersection(&box_screen) {
                            renderer.fill_quad(
                                Quad {
                                    bounds: clipped,
                                    ..Quad::default()
                                },
                                Background::Color(theme.panel_bg),
                            );
                        }
                    }
                    for cell in cells {
                        let cell_rect = Rectangle::new(
                            Point::new(
                                box_screen.x + cell.rect.x - box_rect.x - hs,
                                origin.y + cell.rect.y,
                            ),
                            cell.rect.size(),
                        );
                        if !cell_rect.intersects(&visible) {
                            continue;
                        }
                        self.draw_inline_text(
                            renderer,
                            origin,
                            box_screen,
                            theme,
                            &cell.text,
                            block.block,
                            Some((cell.row, cell.col)),
                            &self.doc.parsed,
                            hs,
                            &|_p| {
                                selection_range_for_item(
                                    &self.doc.parsed,
                                    sel_start,
                                    sel_end,
                                    block.block,
                                    Some((cell.row, cell.col)),
                                )
                            },
                        );
                    }
                    // Grid lines.
                    let total_w: f32 = columns.iter().sum();
                    for row in rows {
                        let y = origin.y + row.y + row.height;
                        let rect = Rectangle::new(
                            Point::new(box_screen.x, y),
                            Size::new(total_w, 1.0),
                        );
                        renderer.fill_quad(
                            Quad {
                                bounds: rect.intersection(&box_screen).unwrap_or(Rectangle::new(Point::ORIGIN, Size::ZERO)),
                                ..Quad::default()
                            },
                            Background::Color(theme.border),
                        );
                    }
                    let mut x = 0.0f32;
                    for w in columns {
                        x += *w;
                        let rect = Rectangle::new(
                            Point::new(box_screen.x + x - hs, box_screen.y),
                            Size::new(1.0, box_screen.height),
                        );
                        if let Some(clipped) = rect.intersection(&box_screen) {
                            renderer.fill_quad(
                                Quad {
                                    bounds: clipped,
                                    ..Quad::default()
                                },
                                Background::Color(theme.border),
                            );
                        }
                    }
                    // Outer border.
                    renderer.fill_quad(
                        Quad {
                            bounds: box_screen,
                            border: Border {
                                color: theme.border,
                                width: 1.0,
                                radius: 5.0.into(),
                            },
                            ..Quad::default()
                        },
                        Background::Color(Color::TRANSPARENT),
                    );
                }
                if *hscroll_max > 0.0 {
                    self.draw_hscrollbar(
                        renderer,
                        &Rectangle::new(
                            Point::new(box_screen.x + 6.0, box_screen.y + box_screen.height - 8.0),
                            Size::new((box_screen.width - 12.0).max(10.0), 4.0),
                        ),
                        hs,
                        *hscroll_max,
                        box_rect.width,
                    );
                }
            }
            BlockGeometry::Rule { rect } => {
                let r = Rectangle::new(
                    Point::new(origin.x + rect.x, origin.y + rect.y),
                    rect.size(),
                );
                renderer.fill_quad(
                    Quad {
                        bounds: r,
                        ..Quad::default()
                    },
                    Background::Color(theme.border),
                );
            }
            BlockGeometry::Opaque {
                text,
                box_rect,
                label,
            } => {
                let box_screen = Rectangle::new(
                    Point::new(origin.x + box_rect.x, origin.y + box_rect.y),
                    box_rect.size(),
                );
                renderer.fill_quad(
                    Quad {
                        bounds: box_screen,
                        border: Border {
                            color: theme.border,
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Quad::default()
                    },
                    Background::Color(theme.panel_bg),
                );
                let lab = CoreText {
                    content: (*label).to_owned(),
                    bounds: Size::new(400.0, 16.0),
                    size: Pixels(10.0),
                    line_height: LineHeight::Relative(1.3),
                    font: theme.ui_font,
                    align_x: TextAlignment::Default,
                    align_y: VerticalAlign::Top,
                    shaping: Shaping::Advanced,
                    wrapping: Wrapping::None,
                };
                renderer.fill_text(
                    lab,
                    Point::new(box_screen.x + 12.0, box_screen.y + 8.0),
                    theme.muted,
                    box_screen,
                );
                renderer.fill_raw(RawText {
                    buffer: Arc::downgrade(&text.buffer),
                    position: Point::new(
                        bounds.x + text.origin_x,
                        bounds.y + text.origin_y - state.scroll_y,
                    ),
                    color: theme.muted,
                    clip_bounds: box_screen,
                });
            }
            BlockGeometry::Frontmatter { text, box_rect } => {
                let box_screen = Rectangle::new(
                    Point::new(origin.x + box_rect.x, origin.y + box_rect.y),
                    box_rect.size(),
                );
                renderer.fill_quad(
                    Quad {
                        bounds: box_screen,
                        border: Border {
                            color: theme.border,
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Quad::default()
                    },
                    Background::Color(theme.panel_bg),
                );
                let lab = CoreText {
                    content: if self.editable { "Frontmatter · Edit in Source" } else { "Frontmatter" }.to_owned(),
                    bounds: Size::new(400.0, 16.0),
                    size: Pixels(12.0),
                    line_height: LineHeight::Relative(1.3),
                    font: theme.ui_font,
                    align_x: TextAlignment::Default,
                    align_y: VerticalAlign::Top,
                    shaping: Shaping::Advanced,
                    wrapping: Wrapping::None,
                };
                renderer.fill_text(
                    lab,
                    Point::new(box_screen.x + 12.0, box_screen.y + 8.0),
                    theme.muted,
                    box_screen,
                );
                renderer.fill_raw(RawText {
                    buffer: Arc::downgrade(&text.buffer),
                    position: Point::new(
                        bounds.x + text.origin_x,
                        bounds.y + text.origin_y - state.scroll_y,
                    ),
                    color: theme.muted,
                    clip_bounds: box_screen,
                });
            }
            BlockGeometry::Image {
                box_rect,
                alt,
                display,
                ..
            } => {
                let box_screen = Rectangle::new(
                    Point::new(origin.x + box_rect.x, origin.y + box_rect.y),
                    box_rect.size(),
                );
                match display {
                    ImageLayoutState::Ready {
                        handle,
                        width,
                        height,
                    } => {
                        let x = box_screen.x + ((box_rect.width - width) / 2.0).max(0.0);
                        let image_bounds = Rectangle::new(
                            Point::new(x, box_screen.y),
                            Size::new(*width, *height),
                        );
                        let image = iced::advanced::image::Image::new(handle.clone());
                        renderer.draw_image(image, image_bounds, visible);
                    }
                    ImageLayoutState::Placeholder { text } => {
                        renderer.fill_quad(
                            Quad {
                                bounds: box_screen,
                                border: Border {
                                    color: theme.border,
                                    width: 1.0,
                                    radius: 6.0.into(),
                                },
                                ..Quad::default()
                            },
                            Background::Color(theme.panel_bg),
                        );
                        let msg = CoreText {
                            content: text.clone(),
                            bounds: Size::new(
                                (box_screen.width - 24.0).max(40.0),
                                (box_screen.height - 16.0).max(16.0),
                            ),
                            size: Pixels(13.0),
                            line_height: LineHeight::Relative(1.4),
                            font: theme.ui_font,
                            align_x: TextAlignment::Default,
                            align_y: VerticalAlign::Center,
                            shaping: Shaping::Advanced,
                            wrapping: Wrapping::Word,
                        };
                        renderer.fill_text(
                            msg,
                            Point::new(box_screen.x + 12.0, box_screen.y + 8.0),
                            theme.muted,
                            box_screen,
                        );
                        let _ = alt;
                    }
                }
            }
        }
        let _ = (doc_layout, screen_top, visible);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inline_text(
        &self,
        renderer: &mut iced::Renderer,
        origin: Point,
        clip: Rectangle,
        theme: &EditorTheme,
        text: &TextCore,
        block: usize,
        cell: Option<(usize, usize)>,
        parsed: &ParsedDoc,
        hs: f32,
        selection_range: &dyn Fn(&InlineContent) -> Option<Range<usize>>,
    ) {
        let content_opt = inline_content_of(parsed, block, cell);
        let screen_origin = Point::new(
            origin.x + text.origin_x - hs,
            origin.y + text.origin_y,
        );
        // Selection highlight.
        if let Some(content) = content_opt {
            if let Some(range) = selection_range(content) {
                for r in text.range_boxes(range) {
                    let rect = Rectangle::new(
                        Point::new(screen_origin.x + r.x, screen_origin.y + r.y),
                        r.size(),
                    );
                    if let Some(clipped) = rect.intersection(&clip) {
                        renderer.fill_quad(
                            Quad {
                                bounds: clipped,
                                ..Quad::default()
                            },
                            Background::Color(theme.selection),
                        );
                    }
                }
            }
            // Inline code backgrounds.
            for span in &content.spans {
                if matches!(span.kind, SpanKind::Code) || span.style.code {
                    for r in text.range_boxes(span.disp.clone()) {
                        let rect = Rectangle::new(
                            Point::new(screen_origin.x + r.x - 2.0, screen_origin.y + r.y + 3.0),
                            Size::new(r.width + 4.0, (r.height - 6.0).max(4.0)),
                        );
                        if let Some(clipped) = rect.intersection(&clip) {
                            renderer.fill_quad(
                                Quad {
                                    bounds: clipped,
                                    border: Border {
                                        radius: 3.0.into(),
                                        ..Border::default()
                                    },
                                    ..Quad::default()
                                },
                                Background::Color(theme.inline_code_bg),
                            );
                        }
                    }
                }
            }
        }
        renderer.fill_raw(RawText {
            buffer: Arc::downgrade(&text.buffer),
            position: screen_origin,
            color: theme.text,
            clip_bounds: clip,
        });
        // Underlines and strikethrough.
        if let Some(content) = content_opt {
            for span in &content.spans {
                if span.style.strikethrough {
                    for r in text.range_boxes(span.disp.clone()) {
                        let rect = Rectangle::new(
                            Point::new(
                                screen_origin.x + r.x,
                                screen_origin.y + r.y + r.height * 0.52,
                            ),
                            Size::new(r.width, 1.2),
                        );
                        if let Some(clipped) = rect.intersection(&clip) {
                            renderer.fill_quad(
                                Quad {
                                    bounds: clipped,
                                    ..Quad::default()
                                },
                                Background::Color(theme.text),
                            );
                        }
                    }
                }
                if span.link.is_some() {
                    for r in text.range_boxes(span.disp.clone()) {
                        let rect = Rectangle::new(
                            Point::new(
                                screen_origin.x + r.x,
                                screen_origin.y + r.y + r.height - 4.0,
                            ),
                            Size::new(r.width, 1.1),
                        );
                        if let Some(clipped) = rect.intersection(&clip) {
                            renderer.fill_quad(
                                Quad {
                                    bounds: clipped,
                                    ..Quad::default()
                                },
                                Background::Color(theme.link),
                            );
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_code_text(
        &self,
        renderer: &mut iced::Renderer,
        origin: Point,
        clip: Rectangle,
        text: &TextCore,
        hscroll: f32,
        sel_start: RichPoint,
        sel_end: RichPoint,
        block: usize,
    ) {
        let theme = self.theme;
        let range = selection_range_for_item(
            &self.doc.parsed,
            sel_start,
            sel_end,
            block,
            None,
        );
        let screen_origin = Point::new(
            origin.x + text.origin_x - hscroll,
            origin.y + text.origin_y,
        );
        if let Some(range) = range {
            for r in text.range_boxes(range) {
                let rect = Rectangle::new(
                    Point::new(screen_origin.x + r.x, screen_origin.y + r.y),
                    r.size(),
                );
                if let Some(clipped) = rect.intersection(&clip) {
                    renderer.fill_quad(
                        Quad {
                            bounds: clipped,
                            ..Quad::default()
                        },
                        Background::Color(theme.selection),
                    );
                }
            }
        }
        renderer.fill_raw(RawText {
            buffer: Arc::downgrade(&text.buffer),
            position: screen_origin,
            color: theme.text,
            clip_bounds: clip,
        });
    }

    fn draw_source(
        &self,
        renderer: &mut iced::Renderer,
        bounds: Rectangle,
        visible: Rectangle,
        state: &State,
        source: &layout::SourceLayout,
    ) {
        let theme = self.theme;
        let scroll_y = state.scroll_y;
        let origin = Point::new(
            bounds.x + source.text.origin_x,
            bounds.y + source.text.origin_y - scroll_y,
        );
        let (a, b) = self.selection;
        let disp_range = source_disp_range(source, a, b);
        if !disp_range.is_empty() {
            for r in source.text.range_boxes(disp_range) {
                let rect = Rectangle::new(Point::new(origin.x + r.x, origin.y + r.y), r.size());
                if let Some(clipped) = rect.intersection(&visible) {
                    renderer.fill_quad(
                        Quad {
                            bounds: clipped,
                            ..Quad::default()
                        },
                        Background::Color(theme.selection),
                    );
                }
            }
        }
        renderer.fill_raw(RawText {
            buffer: Arc::downgrade(&source.text.buffer),
            position: origin,
            color: theme.text,
            clip_bounds: visible,
        });
        if self.editable
            && state.focused
            && state.blink_visible()
            && a == b
        {
            let head_disp = source.mapped.disp_at_source(a, Bias::After);
            let caret = source.text.caret_geometry(head_disp);
            let rect = Rectangle::new(
                Point::new(origin.x + caret.x, origin.y + caret.y),
                Size::new(1.6, caret.height),
            );
            if let Some(clipped) = rect.intersection(&visible) {
                renderer.fill_quad(
                    Quad {
                        bounds: clipped,
                        ..Quad::default()
                    },
                    Background::Color(theme.text),
                );
            }
        }
    }

    fn draw_hscrollbar(
        &self,
        renderer: &mut iced::Renderer,
        track: &Rectangle,
        scroll: f32,
        max_scroll: f32,
        content_width: f32,
    ) {
        if max_scroll <= 0.0 || content_width <= 0.0 {
            return;
        }
        let _ = self.theme;
        let theme = self.theme;
        renderer.fill_quad(
            Quad {
                bounds: *track,
                border: Border {
                    radius: 2.0.into(),
                    ..Border::default()
                },
                ..Quad::default()
            },
            Background::Color(Color { a: 0.35, ..theme.border }),
        );
        let visible = (content_width - max_scroll).max(1.0);
        let frac = (visible / content_width).clamp(0.08, 1.0);
        let thumb_w = (track.width * frac).max(16.0);
        let travel = (track.width - thumb_w).max(1.0);
        let x = track.x + (scroll / max_scroll).clamp(0.0, 1.0) * travel;
        renderer.fill_quad(
            Quad {
                bounds: Rectangle::new(Point::new(x, track.y), Size::new(thumb_w, track.height)),
                border: Border {
                    radius: 2.0.into(),
                    ..Border::default()
                },
                ..Quad::default()
            },
            Background::Color(theme.muted),
        );
    }

    fn draw_scrollbar(
        &self,
        renderer: &mut iced::Renderer,
        bounds: Rectangle,
        state: &State,
        doc_layout: &Layout,
    ) {
        if doc_layout.total_height <= doc_layout.height + 1.0 {
            return;
        }
        let theme = self.theme;
        let (thumb_y, thumb_h) = scrollbar_thumb(bounds, state, doc_layout);
        let track = Rectangle::new(
            Point::new(bounds.x + bounds.width - 8.0, bounds.y),
            Size::new(6.0, bounds.height),
        );
        renderer.fill_quad(
            Quad {
                bounds: Rectangle::new(
                    Point::new(track.x + 1.5, track.y + thumb_y),
                    Size::new(3.0, thumb_h),
                ),
                border: Border {
                    radius: 2.0.into(),
                    ..Border::default()
                },
                ..Quad::default()
            },
            Background::Color(Color { a: 0.45, ..theme.muted }),
        );
    }
}

fn inline_content_of<'a>(
    parsed: &'a ParsedDoc,
    block: usize,
    cell: Option<(usize, usize)>,
) -> Option<&'a InlineContent> {
    let b = parsed.blocks.get(block)?;
    match &b.kind {
        BlockKind::Paragraph { content, .. } | BlockKind::Heading { content, .. } => {
            Some(content)
        }
        BlockKind::Table(table) => {
            let (row, col) = cell?;
            Some(&table.cell(row, col)?.content)
        }
        _ => None,
    }
}

fn selection_range_for_item(
    parsed: &ParsedDoc,
    start: RichPoint,
    end: RichPoint,
    block: usize,
    cell: Option<(usize, usize)>,
) -> Option<Range<usize>> {
    let item_start = RichPoint {
        block,
        cell,
        offset: 0,
    };
    let len = match parsed.item(&item_start)? {
        document::markdown::ItemRef::Inline(c) => c.text.len(),
        document::markdown::ItemRef::Code(m) => m.text.len(),
    };
    let item_end = RichPoint {
        block,
        cell,
        offset: len,
    };
    if item_end <= start || item_start >= end {
        return None;
    }
    if start >= item_start && end <= item_end && start.block == block && end.block == block {
        let s = start.offset.min(len);
        let e = end.offset.min(len);
        return (s < e).then_some(s..e);
    }
    let from = if item_start <= start && start < item_end && start.block == block && start.cell == cell {
        start.offset.min(len)
    } else {
        0
    };
    let to = if item_start < end && end <= item_end && end.block == block && end.cell == cell {
        end.offset.min(len)
    } else {
        len
    };
    (from < to).then_some(from..to)
}

fn table_cell_content(
    parsed: &ParsedDoc,
    block: usize,
    row: usize,
    col: usize,
) -> Option<&InlineContent> {
    let b = parsed.blocks.get(block)?;
    let BlockKind::Table(table) = &b.kind else {
        return None;
    };
    Some(&table.cell(row, col)?.content)
}

/// Drawing helper for a table's cells (kept separate for clarity).
#[allow(dead_code)]
fn table_cell_rect(table: &Table, cell: &CellLayout) -> Rectangle {
    let _ = (table, cell);
    Rectangle::new(Point::ORIGIN, Size::ZERO)
}

#[allow(dead_code)]
fn unused_table_cell_content(
    parsed: &ParsedDoc,
    block: usize,
    row: usize,
    col: usize,
) -> Option<&InlineContent> {
    table_cell_content(parsed, block, row, col)
}
