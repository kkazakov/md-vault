//! Read-only standalone HTML viewer widget.
//!
//! Renders the inert document tree produced by `document::html`: headings,
//! paragraphs, emphasis, lists, quotes, code, tables, rules, links and
//! vault-local images. Text is shaped with cosmic-text through the same
//! pipeline as the Markdown editor and supports selection, copying and
//! clickable local links.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use document::html::{HtmlBlock, HtmlBlockKind, HtmlDocument, HtmlInline};
use iced::advanced::clipboard::{self, Clipboard};
use iced::advanced::graphics::text::{Raw as RawText, Renderer as GraphicsTextRenderer};
use iced::advanced::image::{Image, Renderer as ImageRenderer};
use iced::advanced::layout as iced_layout;
use iced::advanced::renderer::{Quad, Renderer as CoreRenderer};
use iced::advanced::text::{
    Alignment as TextAlignment, LineHeight, Renderer as TextRenderer, Shaping,
    Text as CoreText, Wrapping,
};
use iced::advanced::widget::{
    self,
    tree::{self, Tag, Tree},
    Id, Widget,
};
use iced::advanced::{mouse, renderer, Shell};
use iced::alignment::Vertical as VerticalAlign;
use iced::keyboard::{self, key};
use iced::time::{Duration, Instant};
use iced::{Background, Border, Color, Event, Length, Pixels, Point, Rectangle, Size};

use crate::editor::layout::{
    SpanFamily, SpanSpec, TextCore, build_text_core,
};
use crate::editor::theme::{EditorTheme, ImageState};

pub const HTML_VIEWER_ID: &str = "md-vault.html-viewer";

pub fn html_viewer_id() -> Id {
    Id::new(HTML_VIEWER_ID)
}

#[derive(Debug, Clone)]
pub enum HtmlViewerEvent {
    OpenLink(String),
    FocusRequested,
}

pub struct HtmlViewerProps<'a> {
    pub doc_key: u64,
    pub revision: u64,
    pub page: &'a HtmlDocument,
    pub images: &'a HashMap<String, ImageState>,
    pub images_rev: u64,
    pub theme: &'a EditorTheme,
    pub unavailable: Option<&'a str>,
}

const PAGE_PADDING: f32 = 24.0;
const PAGE_TOP: f32 = 22.0;
const PAGE_BOTTOM: f32 = 48.0;
const BODY_SIZE: f32 = 16.0;
const BODY_LINE: f32 = 25.0;
const CODE_SIZE: f32 = 14.0;
const CODE_LINE: f32 = 21.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct LayoutKey {
    doc_key: u64,
    revision: u64,
    width_bits: u32,
    height_bits: u32,
    theme_hash: u64,
    images_rev: u64,
    unavailable_hash: u64,
}

#[derive(Debug, Clone)]
struct LinkSpan {
    local: Range<usize>,
    dest: String,
}

struct Chunk {
    core: TextCore,
    global_start: usize,
    links: Vec<LinkSpan>,
    strikes: Vec<Range<usize>>,
}

struct BorderPaint {
    color: Color,
    width: f32,
}

enum Element {
    Text {
        chunk: usize,
    },
    Quad {
        rect: Rectangle,
        color: Color,
        border: Option<BorderPaint>,
        radius: f32,
    },
    Rule {
        rect: Rectangle,
        color: Color,
    },
    Image {
        rect: Rectangle,
        src: String,
    },
    Label {
        pos: Point,
        text: String,
        size: f32,
        color: Color,
        mono: bool,
    },
}

struct Layout {
    key: LayoutKey,
    height: f32,
    total_height: f32,
    full_text: String,
    chunks: Vec<Chunk>,
    elements: Vec<Element>,
}

struct InlineRun {
    text: String,
    spans: Vec<SpanSpec>,
    links: Vec<LinkSpan>,
    strikes: Vec<Range<usize>>,
}

fn inline_run(inlines: &[HtmlInline], theme: &EditorTheme, base_bold: bool) -> InlineRun {
    let mut run = InlineRun {
        text: String::new(),
        spans: Vec::new(),
        links: Vec::new(),
        strikes: Vec::new(),
    };
    for item in inlines {
        match item {
            HtmlInline::Break => run.text.push('\n'),
            HtmlInline::Text { text, style } => {
                if text.is_empty() {
                    continue;
                }
                let start = run.text.len();
                run.text.push_str(text);
                let end = run.text.len();
                let link = style
                    .link
                    .as_deref()
                    .filter(|d| !d.trim().is_empty());
                let color = if link.is_some() {
                    theme.link
                } else {
                    theme.text
                };
                run.spans.push(SpanSpec {
                    start,
                    end,
                    family: if style.code {
                        SpanFamily::Mono
                    } else {
                        SpanFamily::Sans
                    },
                    bold: style.bold || base_bold,
                    italic: style.italic,
                    color,
                    size: None,
                });
                if let Some(dest) = link {
                    if let Some(last) = run.links.last_mut() {
                        if last.dest == dest && last.local.end == start {
                            last.local.end = end;
                        } else {
                            run.links.push(LinkSpan {
                                local: start..end,
                                dest: dest.to_owned(),
                            });
                        }
                    } else {
                        run.links.push(LinkSpan {
                            local: start..end,
                            dest: dest.to_owned(),
                        });
                    }
                }
                if style.strike {
                    run.strikes.push(start..end);
                }
            }
        }
    }
    run
}

struct Builder<'a> {
    theme: &'a EditorTheme,
    images: &'a HashMap<String, ImageState>,
    y: f32,
    full_text: String,
    chunks: Vec<Chunk>,
    elements: Vec<Element>,
    started: bool,
}

impl<'a> Builder<'a> {
    fn new(theme: &'a EditorTheme, images: &'a HashMap<String, ImageState>) -> Self {
        Self {
            theme,
            images,
            y: PAGE_TOP,
            full_text: String::new(),
            chunks: Vec::new(),
            elements: Vec::new(),
            started: false,
        }
    }

    fn push_chunk(
        &mut self,
        text: String,
        spans: Vec<SpanSpec>,
        links: Vec<LinkSpan>,
        strikes: Vec<Range<usize>>,
        size: f32,
        line_h: f32,
        wrap: Option<f32>,
        x: f32,
        y: f32,
        color: Color,
    ) -> (usize, f32) {
        let global_start = self.full_text.len();
        self.full_text.push_str(&text);
        let core = build_text_core(
            &text,
            spans,
            size,
            line_h,
            wrap,
            color,
            x,
            y,
        );
        let height = core.height;
        let idx = self.chunks.len();
        self.chunks.push(Chunk {
            core,
            global_start,
            links,
            strikes,
        });
        self.full_text.push('\n');
        (idx, height)
    }

    fn blocks(&mut self, blocks: &[HtmlBlock], x: f32, avail: f32) {
        for block in blocks {
            self.block(block, x, avail);
        }
    }

    fn block(&mut self, block: &HtmlBlock, x: f32, avail: f32) {
        match &block.kind {
            HtmlBlockKind::Heading { level, inlines } => {
                if self.started {
                    self.y += 10.0;
                }
                self.started = true;
                let size: f32 = match level {
                    1 => 30.0,
                    2 => 25.0,
                    3 => 21.0,
                    4 => 19.0,
                    5 => 17.0,
                    _ => 16.0,
                };
                let line_h = (size * 1.28).max(size + 4.0);
                let run = inline_run(inlines, self.theme, true);
                if run.text.is_empty() {
                    return;
                }
                let (idx, h) = self.push_chunk(
                    run.text,
                    run.spans,
                    run.links,
                    run.strikes,
                    size,
                    line_h,
                    Some(avail),
                    x,
                    self.y,
                    self.theme.text,
                );
                self.elements.push(Element::Text { chunk: idx });
                self.y += h + 9.0;
            }
            HtmlBlockKind::Paragraph(inlines) => {
                let run = inline_run(inlines, self.theme, false);
                if run.text.is_empty() {
                    return;
                }
                self.started = true;
                let (idx, h) = self.push_chunk(
                    run.text,
                    run.spans,
                    run.links,
                    run.strikes,
                    BODY_SIZE,
                    BODY_LINE,
                    Some(avail),
                    x,
                    self.y,
                    self.theme.text,
                );
                self.elements.push(Element::Text { chunk: idx });
                self.y += h + 11.0;
            }
            HtmlBlockKind::List { ordered, items } => {
                self.started = true;
                let marker_w = 24.0;
                let inner_x = x + marker_w;
                let inner_avail = (avail - marker_w).max(80.0);
                for (index, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}.", index + 1)
                    } else {
                        "•".to_owned()
                    };
                    self.elements.push(Element::Label {
                        pos: Point::new(x + 2.0, self.y + 1.0),
                        text: marker,
                        size: 15.0,
                        color: self.theme.muted,
                        mono: false,
                    });
                    let before_y = self.y;
                    let before_chunks = self.chunks.len();
                    self.blocks(item, inner_x, inner_avail);
                    if self.chunks.len() == before_chunks {
                        self.y = before_y + BODY_LINE;
                    }
                    self.y += 4.0;
                }
                self.y += 7.0;
            }
            HtmlBlockKind::Quote(inner) => {
                self.started = true;
                let insert_at = self.elements.len();
                let top = self.y;
                self.blocks(inner, x + 16.0, (avail - 16.0).max(80.0));
                let height = self.y - top;
                if height > 6.0 {
                    self.elements.insert(
                        insert_at,
                        Element::Quad {
                            rect: Rectangle::new(
                                Point::new(x + 2.0, top + 2.0),
                                Size::new(3.0, (height - 4.0).max(4.0)),
                            ),
                            color: self.theme.quote_bar,
                            border: None,
                            radius: 2.0,
                        },
                    );
                }
                self.y += 6.0;
            }
            HtmlBlockKind::CodeBlock { language, text } => {
                self.started = true;
                let lang_h = if language.is_some() { 16.0 } else { 0.0 };
                let text_x = x + 12.0;
                let text_y = self.y + 10.0 + lang_h;
                let wrap = (avail - 24.0).max(80.0);
                let spans = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![SpanSpec {
                        start: 0,
                        end: text.len(),
                        family: SpanFamily::Mono,
                        bold: false,
                        italic: false,
                        color: self.theme.text,
                        size: None,
                    }]
                };
                let (idx, h) = self.push_chunk(
                    text.clone(),
                    spans,
                    Vec::new(),
                    Vec::new(),
                    CODE_SIZE,
                    CODE_LINE,
                    Some(wrap),
                    text_x,
                    text_y,
                    self.theme.text,
                );
                let box_h = h + lang_h + 20.0;
                self.elements.push(Element::Quad {
                    rect: Rectangle::new(
                        Point::new(x, self.y),
                        Size::new(avail, box_h),
                    ),
                    color: self.theme.code_bg,
                    border: Some(BorderPaint {
                        color: self.theme.border,
                        width: 1.0,
                    }),
                    radius: 6.0,
                });
                if let Some(lang) = language {
                    self.elements.push(Element::Label {
                        pos: Point::new(text_x, self.y + 7.0),
                        text: lang.clone(),
                        size: 12.0,
                        color: self.theme.muted,
                        mono: true,
                    });
                }
                self.elements.push(Element::Text { chunk: idx });
                self.y += box_h + 13.0;
            }
            HtmlBlockKind::Table { head, rows } => {
                self.started = true;
                let mut all_rows: Vec<(&Vec<Vec<HtmlInline>>, bool)> = Vec::new();
                for row in head {
                    all_rows.push((row, true));
                }
                for row in rows {
                    all_rows.push((row, false));
                }
                let cols = all_rows.iter().map(|(r, _)| r.len()).max().unwrap_or(0);
                if cols == 0 {
                    return;
                }
                let table_start = self.elements.len();
                let table_top = self.y;
                let col_w = avail / cols as f32;
                let mut row_top = self.y;
                for (cells, is_header) in all_rows {
                    let mut chunk_ids = Vec::with_capacity(cols);
                    let mut row_h = 26.0f32;
                    for col in 0..cols {
                        let inlines: &[HtmlInline] = cells
                            .get(col)
                            .map(|v| v.as_slice())
                            .unwrap_or(&[]);
                        let run = inline_run(inlines, self.theme, is_header);
                        let text = if run.text.is_empty() {
                            " ".to_owned()
                        } else {
                            run.text
                        };
                        let (idx, h) = self.push_chunk(
                            text,
                            run.spans,
                            run.links,
                            run.strikes,
                            BODY_SIZE,
                            BODY_LINE,
                            Some((col_w - 16.0).max(24.0)),
                            x + col as f32 * col_w + 8.0,
                            row_top + 8.0,
                            self.theme.text,
                        );
                        row_h = row_h.max(h + 16.0);
                        chunk_ids.push(idx);
                    }
                    if is_header {
                        self.elements.push(Element::Quad {
                            rect: Rectangle::new(
                                Point::new(x, row_top),
                                Size::new(avail, row_h),
                            ),
                            color: self.theme.panel_bg,
                            border: None,
                            radius: 0.0,
                        });
                    }
                    for chunk in chunk_ids {
                        self.elements.push(Element::Text { chunk });
                    }
                    self.elements.push(Element::Rule {
                        rect: Rectangle::new(
                            Point::new(x, row_top + row_h),
                            Size::new(avail, 1.0),
                        ),
                        color: self.theme.border,
                    });
                    row_top += row_h;
                }
                let table_h = row_top - table_top;
                // Outer border and vertical separators behind the text.
                for c in 1..cols {
                    let vx = x + c as f32 * col_w;
                    self.elements.insert(
                        table_start,
                        Element::Quad {
                            rect: Rectangle::new(
                                Point::new(vx, table_top),
                                Size::new(1.0, table_h),
                            ),
                            color: self.theme.border,
                            border: None,
                            radius: 0.0,
                        },
                    );
                }
                self.elements.insert(
                    table_start,
                    Element::Quad {
                        rect: Rectangle::new(
                            Point::new(x, table_top),
                            Size::new(avail, table_h),
                        ),
                        color: Color::TRANSPARENT,
                        border: Some(BorderPaint {
                            color: self.theme.border,
                            width: 1.0,
                        }),
                        radius: 4.0,
                    },
                );
                self.y = row_top + 15.0;
            }
            HtmlBlockKind::Rule => {
                self.started = true;
                self.y += 7.0;
                self.elements.push(Element::Rule {
                    rect: Rectangle::new(
                        Point::new(x, self.y),
                        Size::new(avail, 1.0),
                    ),
                    color: self.theme.border,
                });
                self.y += 13.0;
            }
            HtmlBlockKind::Image { src, alt } => {
                self.started = true;
                match self.images.get(src) {
                    Some(ImageState::Ready {
                        handle: _,
                        width,
                        height,
                    }) if *width > 0 && *height > 0 => {
                        let iw = *width as f32;
                        let ih = *height as f32;
                        let mut scale = (avail / iw).min(1.0);
                        if ih * scale > 620.0 {
                            scale = 620.0 / ih;
                        }
                        let w = (iw * scale).max(1.0);
                        let h = (ih * scale).max(1.0);
                        self.elements.push(Element::Image {
                            rect: Rectangle::new(Point::new(x, self.y), Size::new(w, h)),
                            src: src.clone(),
                        });
                        self.y += h + 13.0;
                    }
                    Some(ImageState::Ready { .. }) | Some(ImageState::Loading) | None => {
                        let box_w = avail.min(260.0);
                        self.elements.push(Element::Quad {
                            rect: Rectangle::new(
                                Point::new(x, self.y),
                                Size::new(box_w, 64.0),
                            ),
                            color: self.theme.panel_bg,
                            border: Some(BorderPaint {
                                color: self.theme.border,
                                width: 1.0,
                            }),
                            radius: 6.0,
                        });
                        self.elements.push(Element::Label {
                            pos: Point::new(x + 12.0, self.y + 21.0),
                            text: "Loading image…".to_owned(),
                            size: 13.0,
                            color: self.theme.muted,
                            mono: false,
                        });
                        self.y += 76.0;
                    }
                    Some(ImageState::Unavailable { message }) => {
                        let label = if alt.trim().is_empty() {
                            message.clone()
                        } else {
                            format!("{} — {}", alt.trim(), message)
                        };
                        let spans = vec![SpanSpec {
                            start: 0,
                            end: label.len(),
                            family: SpanFamily::Sans,
                            bold: false,
                            italic: true,
                            color: self.theme.muted,
                            size: None,
                        }];
                        let (idx, h) = self.push_chunk(
                            label,
                            spans,
                            Vec::new(),
                            Vec::new(),
                            BODY_SIZE - 1.0,
                            BODY_LINE - 2.0,
                            Some(avail),
                            x,
                            self.y,
                            self.theme.muted,
                        );
                        self.elements.push(Element::Text { chunk: idx });
                        self.y += h + 11.0;
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct State {
    doc_key: u64,
    layout: Option<Layout>,
    scroll_y: f32,
    selection: Option<(usize, usize)>,
    drag: Option<Drag>,
    last_click: Option<ClickRecord>,
    focused: bool,
    modifiers: keyboard::Modifiers,
}

enum Drag {
    Select {
        anchor_global: usize,
        start_pos: Point,
        moved: bool,
        link: Option<String>,
    },
    Scrollbar {
        offset: f32,
    },
}

struct ClickRecord {
    at: Instant,
    pos: Point,
    count: u8,
}

impl State {
    fn reset_for_doc(&mut self, doc_key: u64) {
        self.doc_key = doc_key;
        self.layout = None;
        self.scroll_y = 0.0;
        self.selection = None;
        self.drag = None;
        self.last_click = None;
        self.modifiers = keyboard::Modifiers::default();
    }

    fn max_scroll(&self) -> f32 {
        self.layout
            .as_ref()
            .map(|l| (l.total_height - l.height).max(0.0))
            .unwrap_or(0.0)
    }
}

impl widget::operation::Focusable for State {
    fn is_focused(&self) -> bool {
        self.focused
    }

    fn focus(&mut self) {
        self.focused = true;
    }

    fn unfocus(&mut self) {
        self.focused = false;
        self.drag = None;
    }
}

pub struct HtmlViewer<'a, Message> {
    props: HtmlViewerProps<'a>,
    id: Id,
    on_event: Box<dyn Fn(HtmlViewerEvent) -> Message + 'a>,
}

pub fn html_viewer<'a, Message>(
    props: HtmlViewerProps<'a>,
    on_event: impl Fn(HtmlViewerEvent) -> Message + 'a,
) -> HtmlViewer<'a, Message> {
    HtmlViewer {
        props,
        id: Id::new(HTML_VIEWER_ID),
        on_event: Box::new(on_event),
    }
}

impl<'a, Message: 'a> From<HtmlViewer<'a, Message>> for iced::Element<'a, Message> {
    fn from(viewer: HtmlViewer<'a, Message>) -> Self {
        Self::new(viewer)
    }
}

impl<'a, Message: 'a> Widget<Message, iced::Theme, iced::Renderer>
    for HtmlViewer<'a, Message>
{
    fn tag(&self) -> Tag {
        Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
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
        widget_layout: iced_layout::Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let bounds = widget_layout.bounds();
        let state = tree.state.downcast_mut::<State>();
        if state.doc_key != self.props.doc_key && state.layout.is_some() {
            let key = self.props.doc_key;
            state.reset_for_doc(key);
        }
        state.doc_key = self.props.doc_key;
        self.ensure_layout(state, bounds.width, bounds.height);

        match event {
            Event::Mouse(mouse_event) => {
                if self.handle_mouse(state, bounds, mouse_event, &cursor, clipboard, shell) {
                    shell.capture_event();
                }
            }
            Event::Keyboard(keyboard_event) => {
                if self.handle_keyboard(state, bounds, keyboard_event, clipboard, shell) {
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
        _defaults: &renderer::Style,
        widget_layout: iced_layout::Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = widget_layout.bounds();
        let state = tree.state.downcast_ref::<State>();
        let Some(layout) = state.layout.as_ref() else {
            return;
        };
        let theme = self.props.theme;
        renderer.fill_quad(
            Quad {
                bounds,
                border: Border::default(),
                ..Quad::default()
            },
            Background::Color(theme.background),
        );
        renderer.with_layer(bounds, |renderer| {
            let base = Point::new(bounds.x, bounds.y - state.scroll_y);
            if let Some((a, b)) = state.selection {
                let (s, e) = if a <= b { (a, b) } else { (b, a) };
                for chunk in &layout.chunks {
                    let c_start = chunk.global_start;
                    let c_end = c_start + chunk.core.text_len;
                    let is = s.max(c_start);
                    let ie = e.min(c_end);
                    if is >= ie {
                        continue;
                    }
                    for r in chunk.core.range_boxes((is - c_start)..(ie - c_start)) {
                        let rect = Rectangle::new(
                            Point::new(
                                base.x + chunk.core.origin_x + r.x,
                                base.y + chunk.core.origin_y + r.y,
                            ),
                            r.size(),
                        );
                        if let Some(clipped) = rect.intersection(&bounds) {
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
            }
            for element in &layout.elements {
                match element {
                    Element::Text { chunk } => {
                        let ch = &layout.chunks[*chunk];
                        let origin = Point::new(
                            base.x + ch.core.origin_x,
                            base.y + ch.core.origin_y,
                        );
                        let top = ch.core.origin_y - state.scroll_y;
                        if top > bounds.height + 20.0
                            || top + ch.core.height < -20.0
                        {
                            continue;
                        }
                        renderer.fill_raw(RawText {
                            buffer: Arc::downgrade(&ch.core.buffer),
                            position: origin,
                            color: theme.text,
                            clip_bounds: bounds,
                        });
                        for link in &ch.links {
                            for r in ch.core.range_boxes(link.local.clone()) {
                                let rect = Rectangle::new(
                                    Point::new(
                                        origin.x + r.x,
                                        origin.y + r.y + r.height * 0.86,
                                    ),
                                    Size::new(r.width, 1.0),
                                );
                                if let Some(clipped) = rect.intersection(&bounds) {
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
                        for strike in &ch.strikes {
                            for r in ch.core.range_boxes(strike.clone()) {
                                let rect = Rectangle::new(
                                    Point::new(
                                        origin.x + r.x,
                                        origin.y + r.y + r.height * 0.52,
                                    ),
                                    Size::new(r.width, 1.2),
                                );
                                if let Some(clipped) = rect.intersection(&bounds) {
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
                    }
                    Element::Quad {
                        rect,
                        color,
                        border,
                        radius,
                    } => {
                        let screen = Rectangle::new(
                            Point::new(base.x + rect.x, base.y + rect.y),
                            rect.size(),
                        );
                        if screen.intersection(&bounds).is_none() {
                            continue;
                        }
                        let border = border
                            .as_ref()
                            .map(|b| Border {
                                color: b.color,
                                width: b.width,
                                radius: (*radius).into(),
                            })
                            .unwrap_or_else(|| Border {
                                radius: (*radius).into(),
                                ..Border::default()
                            });
                        renderer.fill_quad(
                            Quad {
                                bounds: screen,
                                border,
                                ..Quad::default()
                            },
                            Background::Color(*color),
                        );
                    }
                    Element::Rule { rect, color } => {
                        let screen = Rectangle::new(
                            Point::new(base.x + rect.x, base.y + rect.y),
                            rect.size(),
                        );
                        if screen.intersection(&bounds).is_some() {
                            renderer.fill_quad(
                                Quad {
                                    bounds: screen,
                                    ..Quad::default()
                                },
                                Background::Color(*color),
                            );
                        }
                    }
                    Element::Image { rect, src } => {
                        if let Some(ImageState::Ready { handle, .. }) =
                            self.props.images.get(src)
                        {
                            let screen = Rectangle::new(
                                Point::new(base.x + rect.x, base.y + rect.y),
                                rect.size(),
                            );
                            if screen.intersection(&bounds).is_some() {
                                renderer.draw_image(
                                    Image::new(handle.clone()),
                                    screen,
                                    bounds,
                                );
                            }
                        }
                    }
                    Element::Label {
                        pos,
                        text,
                        size,
                        color,
                        mono,
                    } => {
                        let screen_pos = Point::new(base.x + pos.x, base.y + pos.y);
                        if screen_pos.y + size * 2.0 < bounds.y
                            || screen_pos.y > bounds.y + bounds.height
                        {
                            continue;
                        }
                        let label = CoreText {
                            content: text.clone(),
                            bounds: Size::new(200.0, size * 1.6),
                            size: Pixels(*size),
                            line_height: LineHeight::Relative(1.35),
                            font: if *mono {
                                theme.mono_font
                            } else {
                                theme.ui_font
                            },
                            align_x: TextAlignment::Left,
                            align_y: VerticalAlign::Top,
                            shaping: Shaping::Advanced,
                            wrapping: Wrapping::None,
                        };
                        renderer.fill_text(label, screen_pos, *color, bounds);
                    }
                }
            }
            self.draw_scrollbar(renderer, bounds, state, layout);
        });
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        widget_layout: iced_layout::Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn widget::operation::Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        operation.focusable(Some(&self.id), widget_layout.bounds(), state);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        widget_layout: iced_layout::Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bounds = widget_layout.bounds();
        let Some(pos) = cursor.position_in(bounds) else {
            return mouse::Interaction::None;
        };
        let state = tree.state.downcast_ref::<State>();
        let Some(layout) = state.layout.as_ref() else {
            return mouse::Interaction::None;
        };
        if pos.x >= bounds.width - 14.0 && layout.total_height > layout.height + 1.0 {
            return mouse::Interaction::Grab;
        }
        let content_point = Point::new(pos.x, pos.y + state.scroll_y);
        if let Some((chunk_idx, disp, _)) = hit_text(layout, content_point) {
            if link_at(layout, chunk_idx, disp).is_some() {
                return mouse::Interaction::Pointer;
            }
        }
        mouse::Interaction::Text
    }
}

impl<Message> HtmlViewer<'_, Message> {
    fn ensure_layout(&self, state: &mut State, width: f32, height: f32) {
        let unavailable = self.props.unavailable.unwrap_or("");
        let mut un_hash = 0xcbf29ce484222325u64;
        for byte in unavailable.as_bytes() {
            un_hash ^= u64::from(*byte);
            un_hash = un_hash.wrapping_mul(0x100000001b3);
        }
        let key = LayoutKey {
            doc_key: self.props.doc_key,
            revision: self.props.revision,
            width_bits: width.to_bits(),
            height_bits: height.to_bits(),
            theme_hash: self.props.theme.color_hash(),
            images_rev: self.props.images_rev,
            unavailable_hash: un_hash,
        };
        if state.layout.as_ref().is_some_and(|l| l.key == key) {
            state.scroll_y = state.scroll_y.clamp(0.0, state.max_scroll());
            return;
        }
        let mut builder = Builder::new(self.props.theme, self.props.images);
        let left = PAGE_PADDING;
        let avail = (width - PAGE_PADDING * 2.0).max(120.0);
        if let Some(message) = self.props.unavailable {
            let spans = vec![SpanSpec {
                start: 0,
                end: message.len(),
                family: SpanFamily::Sans,
                bold: false,
                italic: false,
                color: self.props.theme.text,
                size: None,
            }];
            let (idx, h) = builder.push_chunk(
                message.to_owned(),
                spans,
                Vec::new(),
                Vec::new(),
                BODY_SIZE,
                BODY_LINE,
                Some(avail),
                left,
                PAGE_TOP,
                self.props.theme.text,
            );
            builder.elements.push(Element::Text { chunk: idx });
            builder.y = PAGE_TOP + h + PAGE_BOTTOM;
        } else if self.props.page.blocks.is_empty() {
            let message = "This page has no readable content.";
            let spans = vec![SpanSpec {
                start: 0,
                end: message.len(),
                family: SpanFamily::Sans,
                bold: false,
                italic: true,
                color: self.props.theme.muted,
                size: None,
            }];
            let (idx, h) = builder.push_chunk(
                message.to_owned(),
                spans,
                Vec::new(),
                Vec::new(),
                BODY_SIZE,
                BODY_LINE,
                Some(avail),
                left,
                PAGE_TOP,
                self.props.theme.muted,
            );
            builder.elements.push(Element::Text { chunk: idx });
            builder.y = PAGE_TOP + h + PAGE_BOTTOM;
        } else {
            builder.blocks(&self.props.page.blocks, left, avail);
            builder.y += PAGE_BOTTOM;
        }
        let total_height = builder.y.max(height);
        let new_layout = Layout {
            key,
            height,
            total_height,
            full_text: builder.full_text,
            chunks: builder.chunks,
            elements: builder.elements,
        };
        state.layout = Some(new_layout);
        state.scroll_y = state.scroll_y.clamp(0.0, state.max_scroll());
        let len = state
            .layout
            .as_ref()
            .map(|l| l.full_text.len())
            .unwrap_or(0);
        state.selection = state.selection.map(|(a, b)| (a.min(len), b.min(len)));
    }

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
                    return false;
                };
                state.focused = true;
                shell.publish((self.on_event)(HtmlViewerEvent::FocusRequested));
                let Some(layout) = state.layout.as_ref() else {
                    return true;
                };
                // Scrollbar?
                if pos.x >= bounds.width - 14.0
                    && layout.total_height > layout.height + 1.0
                {
                    let (thumb_y, thumb_h) = scrollbar_thumb(bounds, state, layout);
                    if pos.y >= thumb_y && pos.y <= thumb_y + thumb_h {
                        state.drag = Some(Drag::Scrollbar {
                            offset: pos.y - thumb_y,
                        });
                    } else {
                        let frac = ((pos.y - thumb_h / 2.0)
                            / (bounds.height - thumb_h).max(1.0))
                            .clamp(0.0, 1.0);
                        let max = (layout.total_height - layout.height).max(0.0);
                        state.scroll_y = frac * max;
                        shell.request_redraw();
                    }
                    return true;
                }
                let content = Point::new(pos.x, pos.y + state.scroll_y);
                let hit = hit_text(layout, content);
                let now = Instant::now();
                let count = match &state.last_click {
                    Some(last)
                        if now.duration_since(last.at) < Duration::from_millis(400)
                            && (last.pos - pos).x.hypot((last.pos - pos).y) < 5.0 =>
                    {
                        (last.count + 1).min(3)
                    }
                    _ => 1,
                };
                state.last_click = Some(ClickRecord {
                    at: now,
                    pos,
                    count,
                });
                let Some((chunk_idx, disp, global)) = hit else {
                    state.selection = None;
                    state.drag = None;
                    shell.request_redraw();
                    return true;
                };
                if count >= 2 {
                    let text = &layout.full_text;
                    let range = if count >= 3 {
                        let ch = &layout.chunks[chunk_idx];
                        ch.global_start..(ch.global_start + ch.core.text_len)
                    } else {
                        word_range(text, global)
                    };
                    state.selection = Some((range.start, range.end));
                    state.drag = None;
                    shell.request_redraw();
                    return true;
                }
                let link = link_at(layout, chunk_idx, disp).map(str::to_owned);
                let shift = state.modifiers.shift();
                let anchor = if shift {
                    state
                        .selection
                        .map(|(a, b)| a.min(b))
                        .unwrap_or(global)
                } else {
                    global
                };
                if shift {
                    state.selection = Some((anchor, global));
                } else {
                    state.selection = None;
                }
                state.drag = Some(Drag::Select {
                    anchor_global: anchor,
                    start_pos: pos,
                    moved: shift,
                    link: if shift { None } else { link },
                });
                shell.request_redraw();
                true
            }
            mouse::Event::CursorMoved { position: _ } => {
                let Some(pos) = cursor.position_in(bounds) else {
                    return false;
                };
                enum DragKind {
                    None,
                    Scrollbar(f32),
                    Select {
                        anchor: usize,
                        start: Point,
                        moved: bool,
                    },
                }
                let kind = match state.drag.as_ref() {
                    Some(Drag::Scrollbar { offset }) => DragKind::Scrollbar(*offset),
                    Some(Drag::Select {
                        anchor_global,
                        start_pos,
                        moved,
                        ..
                    }) => DragKind::Select {
                        anchor: *anchor_global,
                        start: *start_pos,
                        moved: *moved,
                    },
                    None => DragKind::None,
                };
                match kind {
                    DragKind::Scrollbar(offset) => {
                        let Some(layout) = state.layout.as_ref() else {
                            return true;
                        };
                        let (_, thumb_h) = scrollbar_thumb(bounds, state, layout);
                        let frac = ((pos.y - offset)
                            / (bounds.height - thumb_h).max(1.0))
                            .clamp(0.0, 1.0);
                        let max = (layout.total_height - layout.height).max(0.0);
                        state.scroll_y = frac * max;
                        shell.request_redraw();
                        true
                    }
                    DragKind::Select {
                        anchor,
                        start,
                        moved,
                    } => {
                        let horizontal = (pos.x - start.x).abs();
                        let vertical = (pos.y - start.y).abs();
                        if !moved && horizontal.hypot(vertical) < 4.0 {
                            return true;
                        }
                        let global = {
                            let Some(layout) = state.layout.as_ref() else {
                                return true;
                            };
                            let content_y = pos.y + state.scroll_y;
                            hit_global_at_point(layout, Point::new(pos.x, content_y))
                        };
                        state.selection = Some((anchor, global));
                        if let Some(Drag::Select { moved, .. }) = state.drag.as_mut() {
                            *moved = true;
                        }
                        shell.request_redraw();
                        true
                    }
                    DragKind::None => false,
                }
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                let drag = state.drag.take();
                match drag {
                    Some(Drag::Select {
                        moved,
                        link,
                        start_pos,
                        anchor_global,
                    }) => {
                        if !moved {
                            state.selection = None;
                            if let Some(dest) = link {
                                shell.publish((self.on_event)(HtmlViewerEvent::OpenLink(dest)));
                            } else {
                                let _ = (start_pos, anchor_global);
                            }
                        }
                        shell.request_redraw();
                        true
                    }
                    Some(Drag::Scrollbar { .. }) => true,
                    None => false,
                }
            }
            mouse::Event::WheelScrolled { delta } => {
                if !cursor.is_over(bounds) {
                    return false;
                }
                let (_, dy) = match delta {
                    mouse::ScrollDelta::Lines { x, y } => (x * 44.0, y * 44.0),
                    mouse::ScrollDelta::Pixels { x, y } => (*x, *y),
                };
                let _ = clipboard;
                let max = state.max_scroll();
                state.scroll_y = (state.scroll_y - dy).clamp(0.0, max);
                shell.request_redraw();
                true
            }
            _ => false,
        }
    }

    fn handle_keyboard(
        &self,
        state: &mut State,
        bounds: Rectangle,
        event: &keyboard::Event,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        if let keyboard::Event::ModifiersChanged(modifiers) = event {
            state.modifiers = *modifiers;
            return false;
        }
        let keyboard::Event::KeyPressed {
            key,
            modifiers,
            ..
        } = event
        else {
            return false;
        };
        state.modifiers = *modifiers;
        if !state.focused {
            return false;
        }
        let Some(layout) = state.layout.as_ref() else {
            return false;
        };
        let command = modifiers.command();
        let step = 44.0;
        let max = (layout.total_height - layout.height).max(0.0);
        match key.as_ref() {
            keyboard::Key::Character("c") if command => {
                if let Some((a, b)) = state.selection {
                    let s = clamp_boundary(&layout.full_text, a.min(b));
                    let e = clamp_boundary(&layout.full_text, a.max(b));
                    if s < e {
                        clipboard.write(
                            clipboard::Kind::Standard,
                            layout.full_text[s..e].to_owned(),
                        );
                    }
                }
                true
            }
            keyboard::Key::Character("a") if command => {
                let end = layout.full_text.trim_end_matches('\n').len();
                state.selection = Some((0, end));
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::PageDown) => {
                state.scroll_y =
                    (state.scroll_y + bounds.height * 0.85).clamp(0.0, max);
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::PageUp) => {
                state.scroll_y =
                    (state.scroll_y - bounds.height * 0.85).clamp(0.0, max);
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::Home) => {
                state.scroll_y = 0.0;
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::End) => {
                state.scroll_y = max;
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::ArrowDown) => {
                state.scroll_y = (state.scroll_y + step).clamp(0.0, max);
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::ArrowUp) => {
                state.scroll_y = (state.scroll_y - step).clamp(0.0, max);
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(key::Named::Escape) => {
                state.selection = None;
                state.drag = None;
                shell.request_redraw();
                true
            }
            _ => false,
        }
    }

    fn draw_scrollbar(
        &self,
        renderer: &mut iced::Renderer,
        bounds: Rectangle,
        state: &State,
        layout: &Layout,
    ) {
        if layout.total_height <= layout.height + 1.0 {
            return;
        }
        let theme = self.props.theme;
        let (thumb_y, thumb_h) = scrollbar_thumb(bounds, state, layout);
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
            Background::Color(Color {
                a: 0.45,
                ..theme.muted
            }),
        );
    }
}

fn scrollbar_thumb(bounds: Rectangle, state: &State, layout: &Layout) -> (f32, f32) {
    let view_h = bounds.height.max(1.0);
    let total = layout.total_height.max(view_h);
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

fn hit_text(layout: &Layout, point: Point) -> Option<(usize, usize, usize)> {
    for (idx, chunk) in layout.chunks.iter().enumerate().rev() {
        let rel_x = point.x - chunk.core.origin_x;
        let rel_y = point.y - chunk.core.origin_y;
        if rel_x >= -4.0
            && rel_x <= chunk.core.layout_width + 4.0
            && rel_y >= -1.0
            && rel_y <= chunk.core.height + 1.0
        {
            let disp = chunk
                .core
                .hit_point(rel_x.max(0.0), rel_y.max(0.0))
                .unwrap_or(0);
            let disp = clamp_boundary(&layout.full_text, chunk.global_start + disp)
                - chunk.global_start;
            return Some((idx, disp, chunk.global_start + disp));
        }
    }
    None
}

fn hit_global_at_point(layout: &Layout, point: Point) -> usize {
    if let Some((_, _, global)) = hit_text(layout, point) {
        return global;
    }
    // Above the first chunk or below the last: clamp to document ends.
    if layout.chunks.is_empty() {
        return 0;
    }
    let first_top = layout.chunks.first().map(|c| c.core.origin_y).unwrap_or(0.0);
    if point.y < first_top {
        0
    } else {
        layout.full_text.trim_end_matches('\n').len()
    }
}

fn link_at(layout: &Layout, chunk_idx: usize, disp: usize) -> Option<&str> {
    let chunk = layout.chunks.get(chunk_idx)?;
    chunk
        .links
        .iter()
        .find(|link| link.local.start <= disp && disp < link.local.end)
        .map(|link| link.dest.as_str())
}

fn clamp_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn word_range(text: &str, offset: usize) -> Range<usize> {
    let offset = clamp_boundary(text, offset);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = offset;
    while start > 0 {
        let ch = text[..start].chars().next_back().unwrap();
        if is_word(ch) {
            start -= ch.len_utf8();
        } else {
            break;
        }
    }
    let mut end = offset;
    while end < text.len() {
        let ch = text[end..].chars().next().unwrap();
        if is_word(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    if start == end {
        // Whitespace or punctuation: select the character under the cursor,
        // or the preceding character at end of text.
        if offset < text.len() {
            let ch = text[offset..].chars().next().unwrap();
            start = offset;
            end = offset + ch.len_utf8();
        } else if offset > 0 {
            let ch = text[..offset].chars().next_back().unwrap();
            start = offset - ch.len_utf8();
            end = offset;
        }
    }
    start..end
}
