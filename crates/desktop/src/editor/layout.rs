//! Document layout for the rich and source editor views.
//!
//! Text shaping and line breaking use cosmic-text through iced's font system,
//! so the custom widget can draw glyphs through iced's raw text primitive.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;

use document::markdown::{
    Bias, BlockKind, ImageBlock, InlineContent, InlineStyle, LineEnding,
    ListMarkerKind, MappedText, MarkdownSnapshot, ParsedDoc, SpanKind, TableAlign,
};
use iced::advanced::graphics::text::cosmic_text::{
    self, Attrs, Buffer, Family, Metrics, Shaping, Style as CosmicStyle, Weight, Wrap,
};
use iced::advanced::graphics::text::font_system;
use iced::{Color, Point, Rectangle, Size};

use super::theme::{EditorTheme, ImageState, NoteWidthMode, ViewMode, to_cosmic_color};

pub const SIDE_PADDING: f32 = 24.0;
pub const TOP_PADDING: f32 = 22.0;
pub const BOTTOM_PADDING: f32 = 48.0;
pub const NARROW_COLUMN_MAX: f32 = 720.0;
pub const QUOTE_INDENT: f32 = 18.0;
pub const LIST_INDENT: f32 = 22.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayoutKey {
    pub doc_key: u64,
    pub revision: u64,
    pub source_hash: u64,
    pub width_bits: u32,
    pub height_bits: u32,
    pub mode: ViewModeKind,
    pub width_mode: NoteWidthModeKind,
    pub theme_hash: u64,
    pub images_rev: u64,
    pub editable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewModeKind {
    Rich,
    Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoteWidthModeKind {
    Wide,
    Narrow,
}

impl From<ViewMode> for ViewModeKind {
    fn from(v: ViewMode) -> Self {
        match v {
            ViewMode::Rich => Self::Rich,
            ViewMode::Source => Self::Source,
        }
    }
}

impl From<NoteWidthMode> for NoteWidthModeKind {
    fn from(v: NoteWidthMode) -> Self {
        match v {
            NoteWidthMode::Wide => Self::Wide,
            NoteWidthMode::Narrow => Self::Narrow,
        }
    }
}

pub struct Layout {
    pub key: LayoutKey,
    pub width: f32,
    pub height: f32,
    pub total_height: f32,
    pub rich: Option<RichLayout>,
    pub source: Option<SourceLayout>,
}

pub struct RichLayout {
    pub blocks: Vec<BlockBox>,
    pub checkbox_hits: Vec<CheckboxHit>,
    pub total_height: f32,
    pub column_left: f32,
    pub column_width: f32,
}

pub struct SourceLayout {
    pub mapped: MappedText,
    pub text: TextCore,
    pub total_height: f32,
}

pub struct BlockBox {
    pub block: usize,
    pub top: f32,
    pub height: f32,
    pub geometry: BlockGeometry,
    pub quote_depth: u8,
    pub quote_bars: Vec<Rectangle>,
    pub list_marker: Option<ListMarkerLayout>,
}

pub struct ListMarkerLayout {
    pub x: f32,
    pub y: f32,
    pub kind: MarkerKind,
    pub checkbox: Option<CheckboxHit>,
}

pub enum MarkerKind {
    Bullet(&'static str),
    Ordered(String, ListMarkerKind),
    Task(bool),
}

#[derive(Debug, Clone, Copy)]
pub struct CheckboxHit {
    pub block: usize,
    pub rect: Rectangle,
}

pub enum BlockGeometry {
    Paragraph {
        text: TextCore,
        placeholder: bool,
    },
    Heading {
        level: u8,
        text: TextCore,
    },
    Code {
        text: TextCore,
        box_rect: Rectangle,
        header_height: f32,
        info: String,
        hscroll_max: f32,
        inner_x: f32,
        inner_width: f32,
    },
    Table {
        cells: Vec<CellLayout>,
        rows: Vec<TableRowLayout>,
        columns: Vec<f32>,
        box_rect: Rectangle,
        total_width: f32,
        hscroll_max: f32,
        alignments: Vec<TableAlign>,
    },
    Rule {
        rect: Rectangle,
    },
    Opaque {
        text: TextCore,
        box_rect: Rectangle,
        label: &'static str,
    },
    Frontmatter {
        text: TextCore,
        box_rect: Rectangle,
    },
    Image {
        box_rect: Rectangle,
        src: String,
        alt: String,
        display: ImageLayoutState,
    },
}

pub enum ImageLayoutState {
    Ready {
        handle: iced::widget::image::Handle,
        width: f32,
        height: f32,
    },
    Placeholder {
        text: String,
    },
}

pub struct TableRowLayout {
    pub y: f32,
    pub height: f32,
    pub is_header: bool,
}

pub struct CellLayout {
    pub row: usize,
    pub col: usize,
    pub rect: Rectangle,
    pub text: TextCore,
}

#[derive(Debug, Clone, Copy)]
pub struct LineMetrics {
    pub top: f32,
    pub height: f32,
    pub width: f32,
}

pub struct TextCore {
    pub buffer: Arc<Buffer>,
    pub line_starts: Vec<usize>,
    pub synthetic_line: Option<LineMetrics>,
    pub origin_x: f32,
    pub origin_y: f32,
    pub layout_width: f32,
    pub min_width: f32,
    pub height: f32,
    pub font_size: f32,
    pub line_height: f32,
    pub text_len: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct CaretGeom {
    pub x: f32,
    pub y: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct VisualLine {
    pub top: f32,
    pub height: f32,
    pub start_disp: usize,
    pub end_disp: usize,
    pub line_i: usize,
    pub synthetic: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SpanFamily {
    Sans,
    Mono,
}

#[derive(Clone)]
pub struct SpanSpec {
    pub start: usize,
    pub end: usize,
    pub family: SpanFamily,
    pub bold: bool,
    pub italic: bool,
    pub color: Color,
    pub size: Option<f32>,
}

enum Built {
    Text(TextCore),
}

fn default_span(text_len: usize, color: Color) -> SpanSpec {
    SpanSpec {
        start: 0,
        end: text_len,
        family: SpanFamily::Sans,
        bold: false,
        italic: false,
        color,
        size: None,
    }
}

pub fn normalize_spans(text: &str, mut spans: Vec<SpanSpec>, color: Color) -> Vec<SpanSpec> {
    let len = text.len();
    spans.retain(|s| s.start < s.end && s.start < len);
    for s in &mut spans {
        s.end = s.end.min(len);
    }
    spans.sort_by_key(|s| s.start);
    let mut fixed: Vec<SpanSpec> = Vec::new();
    let mut cursor = 0usize;
    for s in spans {
        if s.start > cursor {
            fixed.push(SpanSpec {
                start: cursor,
                end: s.start,
                ..default_span(len, color)
            });
        }
        if s.end > s.start {
            let start = s.start.max(cursor);
            if start < s.end {
                fixed.push(SpanSpec { start, ..s });
            }
            cursor = s.end.max(cursor);
        }
    }
    if cursor < len {
        fixed.push(SpanSpec {
            start: cursor,
            end: len,
            ..default_span(len, color)
        });
    }
    if fixed.is_empty() {
        fixed.push(default_span(len, color));
    }
    fixed
}

pub fn build_text_core(
    text: &str,
    spans: Vec<SpanSpec>,
    font_size: f32,
    line_height: f32,
    wrap_width: Option<f32>,
    default_color: Color,
    origin_x: f32,
    origin_y: f32,
) -> TextCore {
    let spans = normalize_spans(text, spans, default_color);
    let mut fs = font_system().write().expect("font system");
    let metrics = Metrics::new(font_size, line_height);
    let mut buffer = Buffer::new(fs.raw(), metrics);
    let width = wrap_width.unwrap_or(1_000_000.0);
    buffer.set_size(fs.raw(), Some(width), Some(f32::MAX));
    buffer.set_wrap(
        fs.raw(),
        if wrap_width.is_some() {
            Wrap::WordOrGlyph
        } else {
            Wrap::None
        },
    );
    let default_attrs = Attrs::new()
        .family(Family::SansSerif)
        .color(to_cosmic_color(default_color));
    let attrs_iter = spans.iter().map(|spec| {
        let slice = &text[spec.start..spec.end];
        let mut attrs = Attrs::new()
            .family(match spec.family {
                SpanFamily::Sans => Family::SansSerif,
                SpanFamily::Mono => Family::Monospace,
            })
            .weight(if spec.bold {
                Weight::BOLD
            } else {
                Weight::NORMAL
            })
            .style(if spec.italic {
                CosmicStyle::Italic
            } else {
                CosmicStyle::Normal
            })
            .color(to_cosmic_color(spec.color));
        if let Some(size) = spec.size {
            if (size - font_size).abs() > 0.01 {
                attrs = attrs.metrics(Metrics::new(size, line_height));
            }
        }
        (slice, attrs)
    });
    buffer.set_rich_text(
        fs.raw(),
        attrs_iter,
        &default_attrs,
        Shaping::Advanced,
        None,
    );
    drop(fs);

    let mut min_width = 0.0f32;
    let mut last_bottom = 0.0f32;
    let mut last_line_height = line_height;
    let mut run_count = 0usize;
    for run in buffer.layout_runs() {
        min_width = min_width.max(run.line_w);
        last_bottom = run.line_top + run.line_height;
        last_line_height = run.line_height;
        run_count += 1;
    }
    if run_count == 0 {
        last_bottom = line_height;
        last_line_height = line_height;
    }
    let mut line_starts = vec![0usize];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let buffer_lines = buffer.lines.len();
    let synthetic_line = if line_starts.len() > buffer_lines {
        Some(LineMetrics {
            top: last_bottom,
            width: 0.0,
            height: last_line_height.max(line_height * 0.5),
        })
    } else {
        None
    };
    let height = if let Some(syn) = &synthetic_line {
        syn.top + syn.height
    } else {
        last_bottom.max(line_height)
    };
    TextCore {
        buffer: Arc::new(buffer),
        line_starts,
        synthetic_line,
        origin_x,
        origin_y,
        layout_width: width,
        min_width,
        height,
        font_size,
        line_height,
        text_len: text.len(),
    }
}

impl TextCore {
    pub fn disp_at_line_local(&self, line: usize, index: usize) -> usize {
        let Some(&start) = self.line_starts.get(line) else {
            return self.text_len;
        };
        let content_len = if line + 1 < self.line_starts.len() {
            self.line_starts[line + 1].saturating_sub(start + 1)
        } else {
            self.text_len.saturating_sub(start)
        };
        start + index.min(content_len)
    }

    pub fn hit_point(&self, x_rel: f32, y_rel: f32) -> Option<usize> {
        if y_rel < 0.0 {
            return Some(self.line_starts.first().copied().unwrap_or(0));
        }
        if let Some(syn) = &self.synthetic_line {
            if y_rel >= syn.top {
                return Some(self.text_len);
            }
        }
        if y_rel >= self.height {
            return Some(self.text_len);
        }
        let cursor = self.buffer.hit(x_rel.max(0.0), y_rel)?;
        Some(self.disp_at_line_local(cursor.line, cursor.index))
    }

    pub fn caret_geometry(&self, disp: usize) -> CaretGeom {
        let disp = disp.min(self.text_len);
        let line = match self.line_starts.binary_search(&disp) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts.get(line).copied().unwrap_or(0);
        let local = disp.saturating_sub(line_start);
        if line >= self.buffer.lines.len() {
            if let Some(syn) = &self.synthetic_line {
                return CaretGeom {
                    x: 0.0,
                    y: syn.top,
                    height: syn.height,
                };
            }
            return CaretGeom {
                x: 0.0,
                y: (self.height - self.line_height).max(0.0),
                height: self.line_height,
            };
        }
        let mut best: Option<CaretGeom> = None;
        let mut last_in_line: Option<CaretGeom> = None;
        for run in self.buffer.layout_runs() {
            if run.line_i != line {
                continue;
            }
            let glyphs = run.glyphs;
            if glyphs.is_empty() {
                let g = CaretGeom {
                    x: 0.0,
                    y: run.line_top,
                    height: run.line_height,
                };
                last_in_line = Some(g);
                if local == 0 {
                    best = Some(g);
                }
                continue;
            }
            let first = glyphs.first().expect("non-empty");
            let last = glyphs.last().expect("non-empty");
            let end_geom = CaretGeom {
                x: last.x + last.w,
                y: run.line_top,
                height: run.line_height,
            };
            last_in_line = Some(end_geom);
            if local >= first.start && local <= last.end {
                let x = caret_x_in_run(glyphs, local);
                let geom = CaretGeom {
                    x,
                    y: run.line_top,
                    height: run.line_height,
                };
                // Later runs win when the boundary is shared (start of the
                // wrapped continuation line).
                best = Some(geom);
            }
        }
        best.or(last_in_line).unwrap_or_else(|| {
            if let Some(syn) = &self.synthetic_line {
                CaretGeom {
                    x: 0.0,
                    y: syn.top,
                    height: syn.height,
                }
            } else {
                CaretGeom {
                    x: 0.0,
                    y: 0.0,
                    height: self.line_height,
                }
            }
        })
    }

    /// Rects covering the given display byte range, relative to the text
    /// origin.
    pub fn range_rects(&self, range: std::ops::Range<usize>) -> Vec<CaretGeom> {
        let mut out = Vec::new();
        let range = range.start.min(self.text_len)..range.end.min(self.text_len);
        if range.is_empty() {
            return out;
        }
        for run in self.buffer.layout_runs() {
            let line_start = self
                .line_starts
                .get(run.line_i)
                .copied()
                .unwrap_or(0);
            let glyphs = run.glyphs;
            if glyphs.is_empty() {
                let line_end = self
                    .line_starts
                    .get(run.line_i + 1)
                    .copied()
                    .unwrap_or(self.text_len);
                if range.start <= line_start && line_start < range.end
                    || (range.start <= line_start && range.end > line_start)
                {
                    out.push(CaretGeom {
                        x: 0.0,
                        y: run.line_top,
                        height: run.line_height,
                    });
                }
                let _ = line_end;
                continue;
            }
            let first = glyphs.first().expect("glyphs");
            let last = glyphs.last().expect("glyphs");
            let run_start = line_start + first.start;
            let run_end = line_start + last.end;
            let s = range.start.max(run_start);
            let e = range.end.min(run_end);
            if s < e {
                let x1 = if s <= run_start {
                    first.x
                } else {
                    caret_x_in_run(glyphs, s - line_start)
                };
                let x2 = if e >= run_end {
                    last.x + last.w
                } else {
                    caret_x_in_run(glyphs, e - line_start)
                };
                if x2 > x1 {
                    out.push(CaretGeom {
                        x: x1,
                        y: run.line_top,
                        height: run.line_height,
                    });
                    // Encode width in a second pass by storing x2 separately:
                    // caller uses `selection_rects` which returns full rects.
                    // To keep this method simple, store width in height? No:
                    // use dedicated width in `range_rects_sized`.
                    out.pop();
                    out.push(CaretGeom {
                        x: x1,
                        y: run.line_top,
                        height: run.line_height,
                    });
                    let _ = x2;
                }
            }
        }
        out
    }

    /// Rects `(x, y, width, height)` covering the display range.
    pub fn range_boxes(&self, range: std::ops::Range<usize>) -> Vec<Rectangle> {
        let mut out = Vec::new();
        let range = range.start.min(self.text_len)..range.end.min(self.text_len);
        if range.is_empty() {
            return out;
        }
        for run in self.buffer.layout_runs() {
            let line_start = self.line_starts.get(run.line_i).copied().unwrap_or(0);
            let glyphs = run.glyphs;
            if glyphs.is_empty() {
                if range.start <= line_start && line_start < range.end {
                    out.push(Rectangle::new(
                        Point::new(0.0, run.line_top),
                        Size::new(6.0, run.line_height),
                    ));
                }
                continue;
            }
            let first = glyphs.first().expect("glyphs");
            let last = glyphs.last().expect("glyphs");
            let run_start = line_start + first.start;
            let run_end = line_start + last.end;
            let s = range.start.max(run_start);
            let e = range.end.min(run_end);
            if s < e {
                let x1 = if s <= run_start {
                    first.x
                } else {
                    caret_x_in_run(glyphs, s - line_start)
                };
                let x2 = if e >= run_end {
                    last.x + last.w
                } else {
                    caret_x_in_run(glyphs, e - line_start)
                };
                if x2 > x1 {
                    out.push(Rectangle::new(
                        Point::new(x1, run.line_top),
                        Size::new(x2 - x1, run.line_height),
                    ));
                }
            }
            // Show a small highlight when the newline after this logical line
            // is selected.
            let next_line_start = self.line_starts.get(run.line_i + 1).copied();
            if let Some(next) = next_line_start {
                let newline_pos = next.saturating_sub(1);
                if range.start <= newline_pos && range.end > newline_pos
                    && range.end <= next
                {
                    let x = last.x + last.w;
                    out.push(Rectangle::new(
                        Point::new(x, run.line_top),
                        Size::new(6.0, run.line_height),
                    ));
                }
            }
        }
        // Trailing synthetic line.
        if let Some(syn) = &self.synthetic_line {
            if range.end > self.text_len.saturating_sub(1)
                && range.start <= self.text_len
                && self.text_len > 0
                && !range.is_empty()
            {
                out.push(Rectangle::new(
                    Point::new(0.0, syn.top),
                    Size::new(6.0, syn.height),
                ));
            }
        }
        out
    }

    pub fn visual_lines(&self) -> Vec<VisualLine> {
        let mut lines = Vec::new();
        for run in self.buffer.layout_runs() {
            let line_start = self.line_starts.get(run.line_i).copied().unwrap_or(0);
            let (start_disp, end_disp) = if let (Some(f), Some(l)) =
                (run.glyphs.first(), run.glyphs.last())
            {
                (line_start + f.start, line_start + l.end)
            } else {
                (line_start, line_start)
            };
            lines.push(VisualLine {
                top: run.line_top,
                height: run.line_height,
                start_disp,
                end_disp,
                line_i: run.line_i,
                synthetic: false,
            });
        }
        if let Some(syn) = &self.synthetic_line {
            lines.push(VisualLine {
                top: syn.top,
                height: syn.height,
                start_disp: self.text_len,
                end_disp: self.text_len,
                line_i: self.buffer.lines.len(),
                synthetic: true,
            });
        }
        lines
    }

    pub fn current_visual_line(&self, lines: &[VisualLine], disp: usize) -> usize {
        let caret = self.caret_geometry(disp);
        let mut best = 0usize;
        let mut best_dist = f32::MAX;
        for (i, line) in lines.iter().enumerate() {
            let dist = (line.top - caret.y).abs();
            if dist < best_dist {
                best_dist = dist;
                best = i;
            }
        }
        best
    }

    pub fn move_vertical(
        &self,
        lines: &[VisualLine],
        disp: usize,
        delta: isize,
        preferred_x: Option<f32>,
    ) -> Option<(usize, f32)> {
        if lines.is_empty() {
            return None;
        }
        let caret = self.caret_geometry(disp);
        let cur = self.current_visual_line(lines, disp) as isize;
        let target = cur + delta;
        if target < 0 || target as usize >= lines.len() {
            return None;
        }
        let x = preferred_x.unwrap_or(caret.x);
        let line = &lines[target as usize];
        let new_disp = if line.synthetic {
            self.text_len
        } else {
            self.hit_point(x, line.top + line.height / 2.0)
                .unwrap_or(disp)
        };
        Some((new_disp, x))
    }

    pub fn line_bounds(&self, lines: &[VisualLine], disp: usize) -> (usize, usize) {
        if lines.is_empty() {
            return (0, self.text_len);
        }
        let idx = self.current_visual_line(lines, disp);
        let line = &lines[idx];
        (line.start_disp, line.end_disp)
    }
}

fn caret_x_in_run(glyphs: &[cosmic_text::LayoutGlyph], local: usize) -> f32 {
    for glyph in glyphs {
        if local <= glyph.start {
            return glyph.x;
        }
        if local < glyph.end {
            let span = (glyph.end - glyph.start).max(1) as f32;
            let frac = (local - glyph.start) as f32 / span;
            return glyph.x + glyph.w * frac;
        }
    }
    glyphs
        .last()
        .map(|g| g.x + g.w)
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// Rich layout
// ---------------------------------------------------------------------------

pub struct LayoutParams<'a> {
    pub doc: &'a MarkdownSnapshot,
    pub doc_key: u64,
    pub mode: ViewMode,
    pub width: f32,
    pub height: f32,
    pub width_mode: NoteWidthMode,
    pub editable: bool,
    pub theme: &'a EditorTheme,
    pub images: &'a HashMap<String, ImageState>,
    pub images_rev: u64,
}

fn source_hash(source: &str) -> u64 {
    // FNV-1a lets an external reload with a fresh document revision (0 again)
    // still invalidate the cached layout and local editor state.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn layout_key(params: &LayoutParams<'_>) -> LayoutKey {
    LayoutKey {
        doc_key: params.doc_key,
        revision: params.doc.revision,
        source_hash: source_hash(&params.doc.source),
        width_bits: params.width.max(1.0).to_bits(),
        height_bits: params.height.max(1.0).to_bits(),
        mode: params.mode.into(),
        width_mode: params.width_mode.into(),
        theme_hash: params.theme.color_hash(),
        images_rev: params.images_rev,
        editable: params.editable,
    }
}

pub fn build_layout(params: &LayoutParams<'_>) -> Layout {
    let key = layout_key(params);
    let width = params.width.max(120.0);
    let height = params.height.max(80.0);
    match params.mode {
        ViewMode::Rich => {
            let rich = build_rich(params, width);
            let total_height = rich.total_height;
            Layout {
                key,
                width,
                height,
                total_height,
                rich: Some(rich),
                source: None,
            }
        }
        ViewMode::Source => {
            let source = build_source(params, width);
            let total_height = source.total_height;
            Layout {
                key,
                width,
                height,
                total_height,
                rich: None,
                source: Some(source),
            }
        }
    }
}

fn column_bounds(params: &LayoutParams<'_>, width: f32) -> (f32, f32) {
    match params.width_mode {
        NoteWidthMode::Wide => (SIDE_PADDING, (width - SIDE_PADDING * 2.0).max(100.0)),
        NoteWidthMode::Narrow => {
            let cw = (width - SIDE_PADDING * 2.0).clamp(100.0, NARROW_COLUMN_MAX);
            let left = ((width - cw) / 2.0).max(SIDE_PADDING);
            (left, cw)
        }
    }
}

fn build_source(params: &LayoutParams<'_>, width: f32) -> SourceLayout {
    let (left, col_width) = column_bounds(params, width);
    let source = &params.doc.source;
    let mapped = MappedText::from_source_normalized(source, 0..source.len());
    let theme = params.theme;
    let size = 14.0;
    let line_height = 21.0;
    let spans = vec![SpanSpec {
        start: 0,
        end: mapped.text.len(),
        family: SpanFamily::Mono,
        bold: false,
        italic: false,
        color: theme.text,
        size: None,
    }];
    let text = build_text_core(
        &mapped.text,
        spans,
        size,
        line_height,
        Some(col_width),
        theme.text,
        left,
        TOP_PADDING,
    );
    let total_height = text.height + TOP_PADDING + BOTTOM_PADDING;
    SourceLayout {
        mapped,
        text,
        total_height,
    }
}

fn build_rich(params: &LayoutParams<'_>, width: f32) -> RichLayout {
    let parsed: &ParsedDoc = &params.doc.parsed;
    let source = &params.doc.source;
    let theme = params.theme;
    let (col_left, col_width) = column_bounds(params, width);
    let mut y = TOP_PADDING;
    let mut blocks: Vec<BlockBox> = Vec::new();
    let mut checkbox_hits: Vec<CheckboxHit> = Vec::new();

    for (block_idx, block) in parsed.blocks.iter().enumerate() {
        let virtual_empty = matches!(
            &block.kind,
            BlockKind::Paragraph {
                virtual_empty: true,
                ..
            }
        );
        if virtual_empty && !params.editable {
            continue;
        }
        let quote_depth = block.quote_depth;
        let list_depth = block.list.map(|l| l.depth).unwrap_or(0);
        let indent = quote_depth as f32 * QUOTE_INDENT
            + block
                .list
                .map(|_| (list_depth as f32 + 1.0) * LIST_INDENT)
                .unwrap_or(0.0);
        let x = col_left + indent;
        let avail_w = (col_width - indent).max(80.0);
        let top = y;

        let mut marker_layout: Option<ListMarkerLayout> = None;
        if let Some(marker) = &block.marker {
            let checkbox_rect = Rectangle::new(
                Point::new(x - 22.0, top + 4.5),
                Size::new(16.0, 16.0),
            );
            let (kind, checkbox) = match marker.kind {
                ListMarkerKind::Bullet => {
                    let bullet = match marker.depth % 3 {
                        0 => "•",
                        1 => "◦",
                        _ => "▪",
                    };
                    (MarkerKind::Bullet(bullet), None)
                }
                ListMarkerKind::Ordered => (
                    MarkerKind::Ordered(
                        format!("{}{}", marker.number, marker.ordered_delim),
                        ListMarkerKind::Ordered,
                    ),
                    None,
                ),
                ListMarkerKind::Task => {
                    let hit = CheckboxHit {
                        block: block_idx,
                        rect: checkbox_rect,
                    };
                    checkbox_hits.push(hit);
                    (
                        MarkerKind::Task(marker.checked),
                        Some(hit),
                    )
                }
            };
            marker_layout = Some(ListMarkerLayout {
                x: x - 22.0,
                y: top,
                kind,
                checkbox,
            });
        }

        let geometry;
        let block_height;
        match &block.kind {
            BlockKind::Paragraph {
                content,
                virtual_empty,
            } => {
                let spans = content_spans(content, theme, theme.body_size, false);
                let line_height = theme.body_size * 1.55;
                let text = build_text_core(
                    &content.text,
                    spans,
                    theme.body_size,
                    line_height,
                    Some(avail_w),
                    theme.text,
                    x,
                    top,
                );
                block_height = text.height;
                geometry = BlockGeometry::Paragraph {
                    text,
                    placeholder: *virtual_empty,
                };
                y = top + block_height + 14.0;
            }
            BlockKind::Heading { level, content, .. } => {
                let size = heading_size(*level);
                let line_height = size * 1.3;
                let spans = content_spans(content, theme, size, true);
                let text = build_text_core(
                    &content.text,
                    spans,
                    size,
                    line_height,
                    Some(avail_w),
                    theme.text,
                    x,
                    top,
                );
                block_height = text.height;
                geometry = BlockGeometry::Heading {
                    level: *level,
                    text,
                };
                y = top + block_height + 12.0;
            }
            BlockKind::Code {
                info,
                content,
                ..
            } => {
                let size = theme.code_size;
                let line_height = 21.0;
                let header_height = if info.is_empty() { 0.0 } else { 24.0 };
                let inner_x = x + 14.0;
                let inner_y = top + 12.0 + header_height;
                let spans = vec![SpanSpec {
                    start: 0,
                    end: content.text.len(),
                    family: SpanFamily::Mono,
                    bold: false,
                    italic: false,
                    color: theme.text,
                    size: None,
                }];
                let text = build_text_core(
                    &content.text,
                    spans,
                    size,
                    line_height,
                    None,
                    theme.text,
                    inner_x,
                    inner_y,
                );
                let inner_width = (avail_w - 28.0).max(40.0);
                let box_height = text.height + 24.0 + header_height;
                let hscroll_max = (text.min_width - inner_width).max(0.0);
                let box_rect = Rectangle::new(Point::new(x, top), Size::new(avail_w, box_height));
                block_height = box_height;
                geometry = BlockGeometry::Code {
                    text,
                    box_rect,
                    header_height,
                    info: info.clone(),
                    hscroll_max,
                    inner_x,
                    inner_width,
                };
                y = top + block_height + 14.0;
            }
            BlockKind::Table(table) => {
                let table_layout = build_table(
                    table,
                    theme,
                    x,
                    top,
                    avail_w,
                );
                block_height = table_layout.height;
                geometry = BlockGeometry::Table {
                    cells: table_layout.cells,
                    rows: table_layout.rows,
                    columns: table_layout.columns,
                    box_rect: table_layout.box_rect,
                    total_width: table_layout.total_width,
                    hscroll_max: table_layout.hscroll_max,
                    alignments: table.alignments.clone(),
                };
                y = top + block_height + 14.0;
            }
            BlockKind::Rule => {
                let rect = Rectangle::new(Point::new(x, top + 6.0), Size::new(avail_w, 1.5));
                block_height = 14.0;
                geometry = BlockGeometry::Rule { rect };
                y = top + block_height + 12.0;
            }
            BlockKind::Opaque { kind } => {
                let raw_owned = source
                    .get(block.range.clone())
                    .unwrap_or("")
                    .trim_end_matches(['\r', '\n'])
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                let raw = raw_owned.as_str();
                let label = match kind {
                    document::markdown::OpaqueKind::HtmlBlock => "HTML BLOCK · edit in Source mode",
                    document::markdown::OpaqueKind::Footnote => "FOOTNOTE · edit in Source mode",
                    document::markdown::OpaqueKind::IndentedCode => "INDENTED CODE · edit in Source mode",
                    document::markdown::OpaqueKind::Unparsed => "UNPARSED MARKDOWN · edit in Source mode",
                };
                let spans = vec![SpanSpec {
                    start: 0,
                    end: raw.len(),
                    family: SpanFamily::Mono,
                    bold: false,
                    italic: false,
                    color: theme.muted,
                    size: None,
                }];
                let text = build_text_core(
                    raw,
                    spans,
                    13.0,
                    19.0,
                    Some((avail_w - 24.0).max(40.0)),
                    theme.muted,
                    x + 12.0,
                    top + 26.0,
                );
                let box_height = text.height + 36.0;
                let box_rect = Rectangle::new(Point::new(x, top), Size::new(avail_w, box_height));
                block_height = box_height;
                geometry = BlockGeometry::Opaque {
                    text,
                    box_rect,
                    label,
                };
                y = top + block_height + 12.0;
            }
            BlockKind::Frontmatter => {
                let raw_owned = source
                    .get(block.range.clone())
                    .unwrap_or("")
                    .trim_end_matches(['\r', '\n'])
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                let raw = raw_owned.as_str();
                let spans = vec![SpanSpec {
                    start: 0,
                    end: raw.len(),
                    family: SpanFamily::Mono,
                    bold: false,
                    italic: false,
                    color: theme.muted,
                    size: None,
                }];
                let text = build_text_core(
                    raw,
                    spans,
                    13.0,
                    19.0,
                    Some((avail_w - 24.0).max(40.0)),
                    theme.muted,
                    x + 12.0,
                    top + 28.0,
                );
                let box_height = text.height + 40.0;
                let box_rect = Rectangle::new(Point::new(x, top), Size::new(avail_w, box_height));
                block_height = box_height;
                geometry = BlockGeometry::Frontmatter { text, box_rect };
                y = top + block_height + 16.0;
            }
            BlockKind::Image(image) => {
                let (display, box_size) = build_image_layout(
                    image,
                    params.images,
                    avail_w,
                );
                let box_rect = Rectangle::new(Point::new(x, top), box_size);
                block_height = box_size.height;
                geometry = BlockGeometry::Image {
                    box_rect,
                    src: image.src.clone(),
                    alt: image.alt.clone(),
                    display,
                };
                y = top + block_height + 14.0;
            }
        }

        let mut quote_bars = Vec::new();
        for d in 0..quote_depth {
            quote_bars.push(Rectangle::new(
                Point::new(col_left + d as f32 * QUOTE_INDENT + 4.0, top),
                Size::new(3.0, block_height),
            ));
        }

        blocks.push(BlockBox {
            block: block_idx,
            top,
            height: block_height,
            geometry,
            quote_depth,
            quote_bars,
            list_marker: marker_layout,
        });
    }

    let total_height = (y + BOTTOM_PADDING).max(80.0);
    RichLayout {
        blocks,
        checkbox_hits,
        total_height,
        column_left: col_left,
        column_width: col_width,
    }
}

fn heading_size(level: u8) -> f32 {
    match level {
        1 => 30.0,
        2 => 25.0,
        3 => 21.0,
        4 => 19.0,
        5 => 17.0,
        _ => 16.0,
    }
}

pub fn content_spans(
    content: &InlineContent,
    theme: &EditorTheme,
    base_size: f32,
    heading_bold: bool,
) -> Vec<SpanSpec> {
    let mut out = Vec::with_capacity(content.spans.len());
    for span in &content.spans {
        let is_code = matches!(span.kind, SpanKind::Code) || span.style.code;
        let is_html = matches!(span.kind, SpanKind::InlineHtml);
        let is_image = matches!(span.kind, SpanKind::Image { .. });
        let is_link = span.link.is_some();
        let color = if is_link {
            theme.link
        } else if is_html || is_image {
            theme.muted
        } else {
            theme.text
        };
        let style: &InlineStyle = &span.style;
        let size = if is_code {
            Some(base_size * 0.9)
        } else if is_html {
            Some(base_size * 0.9)
        } else {
            None
        };
        out.push(SpanSpec {
            start: span.disp.start,
            end: span.disp.end,
            family: if is_code || is_html {
                SpanFamily::Mono
            } else {
                SpanFamily::Sans
            },
            bold: heading_bold || style.bold,
            italic: style.italic,
            color,
            size,
        });
    }
    out
}

struct TableLayoutBuilt {
    cells: Vec<CellLayout>,
    rows: Vec<TableRowLayout>,
    columns: Vec<f32>,
    box_rect: Rectangle,
    total_width: f32,
    hscroll_max: f32,
    height: f32,
}

fn build_table(
    table: &document::markdown::Table,
    theme: &EditorTheme,
    x: f32,
    top: f32,
    avail_w: f32,
) -> TableLayoutBuilt {
    let cols = table.column_count().max(1);
    let font_size = 14.5;
    let line_height = 20.0;
    let pad_x = 10.0;
    let pad_y = 8.0;
    let mut natural = vec![72.0f32; cols];
    for (row, row_data) in std::iter::once((0usize, &table.head))
        .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
    {
        let is_header = row == 0;
        for (col, cell) in row_data.cells.iter().enumerate() {
            if col >= cols {
                break;
            }
            let spans = content_spans(&cell.content, theme, font_size, is_header);
            let measure = build_text_core(
                &cell.content.text,
                spans,
                font_size,
                line_height,
                None,
                theme.text,
                0.0,
                0.0,
            );
            natural[col] = natural[col].max(measure.min_width + pad_x * 2.0);
        }
    }
    let sum: f32 = natural.iter().sum();
    let mut widths = natural.clone();
    if sum < avail_w {
        let extra = (avail_w - sum) / cols as f32;
        for w in &mut widths {
            *w += extra;
        }
    }
    let total_width: f32 = widths.iter().sum();
    let overflow = total_width - avail_w;
    // Ignore sub-pixel rounding overflow so wide tables do not draw a
    // phantom horizontal scrollbar.
    let hscroll_max = if overflow > 0.5 { overflow } else { 0.0 };

    let mut rows: Vec<TableRowLayout> = Vec::new();
    let mut cells: Vec<CellLayout> = Vec::new();
    let mut y = top;
    let all_rows: Vec<(usize, &document::markdown::TableRow)> = std::iter::once((0usize, &table.head))
        .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
        .collect();
    for (row, row_data) in all_rows {
        let is_header = row == 0;
        let mut row_height = 36.0f32;
        let mut cell_builds: Vec<(usize, CellLayout)> = Vec::new();
        let mut cx = x;
        for col in 0..cols {
            let col_w = widths[col];
            let cell = row_data.cells.get(col);
            let rect = Rectangle::new(
                Point::new(cx, y),
                Size::new(col_w, 1.0),
            );
            let (text, content_empty) = if let Some(cell) = cell {
                let spans = content_spans(&cell.content, theme, font_size, is_header);
                let t = build_text_core(
                    &cell.content.text,
                    spans,
                    font_size,
                    line_height,
                    Some((col_w - pad_x * 2.0).max(20.0)),
                    theme.text,
                    cx + pad_x,
                    y + pad_y,
                );
                (t, cell.content.text.is_empty())
            } else {
                let t = build_text_core(
                    "",
                    Vec::new(),
                    font_size,
                    line_height,
                    Some((col_w - pad_x * 2.0).max(20.0)),
                    theme.text,
                    cx + pad_x,
                    y + pad_y,
                );
                (t, true)
            };
            let _ = content_empty;
            row_height = row_height.max(text.height + pad_y * 2.0);
            cell_builds.push((
                col,
                CellLayout {
                    row,
                    col,
                    rect,
                    text,
                },
            ));
            cx += col_w;
        }
        for (_, mut cell) in cell_builds {
            cell.rect.height = row_height;
            // Rebuild text origin y already set; row height can only grow the
            // cell background, text stays top-aligned.
            if is_header {
                cell.text.origin_y = y + pad_y;
            }
            cells.push(cell);
        }
        rows.push(TableRowLayout {
            y,
            height: row_height,
            is_header,
        });
        y += row_height;
    }
    let height = y - top;
    TableLayoutBuilt {
        cells,
        rows,
        columns: widths,
        box_rect: Rectangle::new(Point::new(x, top), Size::new(total_width, height)),
        total_width,
        hscroll_max,
        height,
    }
}

fn build_image_layout(
    image: &ImageBlock,
    images: &HashMap<String, ImageState>,
    avail_w: f32,
) -> (ImageLayoutState, Size) {
    match images.get(&image.src) {
        Some(ImageState::Ready {
            handle,
            width,
            height,
        }) if *width > 0 && *height > 0 => {
            let max_h = 720.0f32;
            let scale = (avail_w / *width as f32)
                .min(max_h / *height as f32)
                .min(1.0);
            let w = (*width as f32 * scale).max(1.0);
            let h = (*height as f32 * scale).max(1.0);
            (
                ImageLayoutState::Ready {
                    handle: handle.clone(),
                    width: w,
                    height: h,
                },
                Size::new(avail_w, h + 8.0),
            )
        }
        Some(ImageState::Unavailable { message }) => {
            let text = if image.alt.is_empty() {
                format!("Image unavailable: {message}")
            } else {
                format!("{} — {message}", image.alt)
            };
            (
                ImageLayoutState::Placeholder { text },
                Size::new(avail_w, 44.0),
            )
        }
        Some(ImageState::Loading) => {
            let text = if image.alt.is_empty() {
                "Loading image…".to_owned()
            } else {
                format!("{} (loading…)", image.alt)
            };
            (
                ImageLayoutState::Placeholder { text },
                Size::new(avail_w, 44.0),
            )
        }
        Some(ImageState::Ready { .. }) => (
            ImageLayoutState::Placeholder {
                text: "Image unavailable: invalid dimensions".to_owned(),
            },
            Size::new(avail_w, 44.0),
        ),
        None => {
            let text = if image.alt.is_empty() {
                format!("Image: {}", image.src)
            } else {
                image.alt.clone()
            };
            (
                ImageLayoutState::Placeholder { text },
                Size::new(avail_w, 44.0),
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Hit testing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum HitInfo {
    Text {
        block: usize,
        cell: Option<(usize, usize)>,
        disp: usize,
        inside_text: bool,
    },
    Checkbox {
        block: usize,
    },
    None,
}

pub struct HitTest {
    pub info: HitInfo,
}

pub fn hit_test(
    layout: &Layout,
    doc: &ParsedDoc,
    images: &HashMap<String, ImageState>,
    point: Point,
    hscroll: &HashMap<usize, f32>,
) -> HitInfo {
    if let Some(source) = &layout.source {
        let rel_x = point.x - source.text.origin_x;
        let rel_y = point.y - source.text.origin_y;
        // Allow clicking in the side padding to snap to the nearest line.
        let disp = source
            .text
            .hit_point(rel_x.max(-20.0), rel_y)
            .unwrap_or(0);
        return HitInfo::Text {
            block: 0,
            cell: None,
            disp,
            inside_text: true,
        };
    }
    let Some(rich) = &layout.rich else {
        return HitInfo::None;
    };
    let _ = (doc, images);
    for hit in &rich.checkbox_hits {
        if hit.rect.contains(point) {
            return HitInfo::Checkbox { block: hit.block };
        }
    }
    let block_box = match rich
        .blocks
        .iter()
        .find(|b| point.y >= b.top && point.y <= b.top + b.height)
    {
        Some(b) => b,
        None => {
            // Click below content: map to the last editable item end via the
            // nearest block.
            return HitInfo::None;
        }
    };
    match &block_box.geometry {
        BlockGeometry::Paragraph { text, .. }
        | BlockGeometry::Heading { text, .. } => {
            let rel_x = point.x - text.origin_x;
            let rel_y = point.y - text.origin_y;
            if let Some(disp) = text.hit_point(rel_x, rel_y) {
                HitInfo::Text {
                    block: block_box.block,
                    cell: None,
                    disp,
                    inside_text: true,
                }
            } else {
                HitInfo::None
            }
        }
        BlockGeometry::Code {
            text,
            inner_x,
            inner_width,
            box_rect,
            ..
        } => {
            if !box_rect.contains(point) && point.y > box_rect.y + box_rect.height {
                return HitInfo::None;
            }
            let hs = hscroll.get(&block_box.block).copied().unwrap_or(0.0);
            let rel_x = (point.x - text.origin_x).max(0.0) + hs;
            let rel_y = point.y - text.origin_y;
            let disp = text.hit_point(rel_x, rel_y).unwrap_or(0);
            let _ = (inner_x, inner_width);
            HitInfo::Text {
                block: block_box.block,
                cell: None,
                disp,
                inside_text: true,
            }
        }
        BlockGeometry::Table {
            cells,
            box_rect,
            ..
        } => {
            if !(point.x >= box_rect.x
                && point.x <= box_rect.x + layout_visible_width(rich, *box_rect))
            {
                return HitInfo::None;
            }
            let hs = hscroll.get(&block_box.block).copied().unwrap_or(0.0);
            let px = point.x + hs;
            for cell in cells {
                if px >= cell.rect.x
                    && px <= cell.rect.x + cell.rect.width
                    && point.y >= cell.rect.y
                    && point.y <= cell.rect.y + cell.rect.height
                {
                    let rel_x = px - cell.text.origin_x;
                    let rel_y = point.y - cell.text.origin_y;
                    let disp = cell.text.hit_point(rel_x, rel_y).unwrap_or(0);
                    return HitInfo::Text {
                        block: block_box.block,
                        cell: Some((cell.row, cell.col)),
                        disp,
                        inside_text: true,
                    };
                }
            }
            HitInfo::None
        }
        BlockGeometry::Rule { .. }
        | BlockGeometry::Opaque { .. }
        | BlockGeometry::Frontmatter { .. }
        | BlockGeometry::Image { .. } => HitInfo::None,
    }
}

fn layout_visible_width(rich: &RichLayout, box_rect: Rectangle) -> f32 {
    // Table/code boxes never extend past the prose column; clamp to it.
    let col_right = rich.column_left + rich.column_width;
    (col_right - box_rect.x).max(40.0)
}

/// Find a table cell layout for a rich point.
pub fn cell_layout<'a>(
    layout: &'a Layout,
    block: usize,
    row: usize,
    col: usize,
) -> Option<&'a CellLayout> {
    let rich = layout.rich.as_ref()?;
    let bb = rich.blocks.iter().find(|b| b.block == block)?;
    match &bb.geometry {
        BlockGeometry::Table { cells, .. } => {
            cells.iter().find(|c| c.row == row && c.col == col)
        }
        _ => None,
    }
}

/// Find the text core and (block, cell) for a rich point.
pub fn text_core_for<'a>(
    layout: &'a Layout,
    block: usize,
    cell: Option<(usize, usize)>,
) -> Option<&'a TextCore> {
    let rich = layout.rich.as_ref()?;
    let bb = rich.blocks.iter().find(|b| b.block == block)?;
    match &bb.geometry {
        BlockGeometry::Paragraph { text, .. }
        | BlockGeometry::Heading { text, .. } => Some(text),
        BlockGeometry::Code { text, .. } => Some(text),
        BlockGeometry::Table { cells, .. } => {
            let (row, col) = cell?;
            cells
                .iter()
                .find(|c| c.row == row && c.col == col)
                .map(|c| &c.text)
        }
        _ => None,
    }
}

/// Bounds of a block in content coordinates.
pub fn block_box<'a>(layout: &'a Layout, block: usize) -> Option<&'a BlockBox> {
    layout
        .rich
        .as_ref()?
        .blocks
        .iter()
        .find(|b| b.block == block)
}

/// Resolve a rich point to a global display location for drawing the caret.
pub fn caret_in_layout(
    layout: &Layout,
    point: document::markdown::RichPoint,
) -> Option<(Point, f32)> {
    let text = text_core_for(layout, point.block, point.cell)?;
    let caret = text.caret_geometry(point.offset);
    Some((
        Point::new(text.origin_x + caret.x, text.origin_y + caret.y),
        caret.height,
    ))
}

/// Selection rectangles for a display range within one text item.
pub fn selection_rects_in_item(
    layout: &Layout,
    block: usize,
    cell: Option<(usize, usize)>,
    range: std::ops::Range<usize>,
) -> Vec<Rectangle> {
    let Some(text) = text_core_for(layout, block, cell) else {
        return Vec::new();
    };
    text.range_boxes(range)
        .into_iter()
        .map(|r| {
            Rectangle::new(
                Point::new(text.origin_x + r.x, text.origin_y + r.y),
                r.size(),
            )
        })
        .collect()
}

/// Source view: display range for a source selection.
pub fn source_disp_range(
    source: &SourceLayout,
    anchor: usize,
    head: usize,
) -> std::ops::Range<usize> {
    let (s, e) = (anchor.min(head), anchor.max(head));
    let a = source.mapped.disp_at_source(s, Bias::After);
    let b = source.mapped.disp_at_source(e, Bias::Before);
    a.min(b)..a.max(b)
}

/// Source view: map a display position to source bytes (following cell start).
pub fn source_pos_at_disp(source: &SourceLayout, disp: usize) -> usize {
    let snapped = source.mapped.snap_disp(disp, Bias::After);
    source.mapped.source_at_disp(snapped)
}

pub fn source_selection_for_disp(
    source: &SourceLayout,
    range: std::ops::Range<usize>,
) -> (usize, usize) {
    let start = range.start.min(source.mapped.text.len());
    let end = range.end.min(source.mapped.text.len());
    if start >= end {
        let pos = source_pos_at_disp(source, start);
        return (pos, pos);
    }
    let cells = source.mapped.cells_for_disp(start..end);
    match (cells.first(), cells.last()) {
        (Some(a), Some(b)) => (a.src.start, b.src.end),
        _ => {
            let a = source_pos_at_disp(source, start);
            (a, a)
        }
    }
}

pub fn line_ending_of(parsed: &ParsedDoc) -> LineEnding {
    parsed.line_ending
}

pub fn _cosmic_attr_probe(_a: Attrs<'static>, _m: Metrics) {}

#[cfg(test)]
mod tests {
    use super::*;
    use document::markdown::MarkdownDocument;

    #[test]
    fn layout_key_changes_when_source_changes_at_same_revision() {
        let theme = EditorTheme::for_theme(&iced::Theme::Dark);
        let images = HashMap::new();
        let before = MarkdownDocument::from_bytes(b"# Before\n").expect("parse before");
        let after = MarkdownDocument::from_bytes(b"# After\n").expect("parse after");
        assert_eq!(before.revision(), after.revision());
        let before_snapshot = before.snapshot();
        let after_snapshot = after.snapshot();
        let params = |doc| LayoutParams {
            doc,
            doc_key: 7,
            mode: ViewMode::Rich,
            width: 800.0,
            height: 600.0,
            width_mode: NoteWidthMode::Wide,
            editable: false,
            theme: &theme,
            images: &images,
            images_rev: 0,
        };
        let key_before = layout_key(&params(&before_snapshot));
        let key_after = layout_key(&params(&after_snapshot));
        assert_ne!(key_before, key_after);
    }
}
