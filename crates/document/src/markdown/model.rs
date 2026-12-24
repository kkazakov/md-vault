//! Markdown source model: blocks, inline spans and lossless byte mappings.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
    Cr,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }

    pub fn detect(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut crlf = 0usize;
        let mut lf = 0usize;
        let mut cr = 0usize;
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        crlf += 1;
                        i += 2;
                        continue;
                    }
                    cr += 1;
                }
                b'\n' => lf += 1,
                _ => {}
            }
            i += 1;
        }
        if crlf >= lf && crlf >= cr && crlf > 0 {
            Self::CrLf
        } else if cr > lf && cr > 0 {
            Self::Cr
        } else {
            Self::Lf
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bias {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharCell {
    /// Display byte range (normally one grapheme cluster).
    pub disp: Range<usize>,
    /// Source byte range that produces it (may include escapes/entities/CRLF).
    pub src: Range<usize>,
}

/// Text displayed linearly, with a per-cell map back to the source bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MappedText {
    pub text: String,
    pub cells: Vec<CharCell>,
    pub source_range: Range<usize>,
}

impl MappedText {
    /// Map a verbatim source slice, normalizing line endings to `\n` in the
    /// displayed text while remembering the original bytes in cells.
    pub fn from_source_normalized(source: &str, range: Range<usize>) -> Self {
        let slice = &source[range.clone()];
        let mut text = String::with_capacity(slice.len());
        let mut cells = Vec::new();
        let mut i = range.start;
        while i < range.end {
            let c = source[i..].chars().next().expect("valid utf-8");
            let len = c.len_utf8();
            if c == '\r' {
                if source.as_bytes().get(i + 1) == Some(&b'\n') && i + 2 <= range.end {
                    let disp_start = text.len();
                    text.push('\n');
                    cells.push(CharCell {
                        disp: disp_start..text.len(),
                        src: i..i + 2,
                    });
                    i += 2;
                } else {
                    let disp_start = text.len();
                    text.push('\n');
                    cells.push(CharCell {
                        disp: disp_start..text.len(),
                        src: i..i + 1,
                    });
                    i += 1;
                }
            } else {
                let disp_start = text.len();
                text.push(c);
                cells.push(CharCell {
                    disp: disp_start..text.len(),
                    src: i..i + len,
                });
                i += len;
            }
        }
        Self {
            text,
            cells,
            source_range: range,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Snap a display offset to a cell boundary. Offsets inside a cell move to
    /// the start (`Before`) or end (`After`) of the cell.
    pub fn snap_disp(&self, disp: usize, bias: Bias) -> usize {
        let disp = disp.min(self.text.len());
        if self.cells.is_empty() {
            return 0;
        }
        let idx = self
            .cells
            .partition_point(|cell| cell.disp.end <= disp);
        if let Some(cell) = self.cells.get(idx) {
            if cell.disp.start < disp && disp < cell.disp.end {
                return match bias {
                    Bias::Before => cell.disp.start,
                    Bias::After => cell.disp.end,
                };
            }
        }
        disp
    }

    /// Source offset for a display boundary. At a boundary the following
    /// cell's source start wins, so gaps hidden between cells (line prefixes)
    /// are skipped forward rather than backward.
    pub fn source_at_disp(&self, disp: usize) -> usize {
        let disp = disp.min(self.text.len());
        let Some(first) = self.cells.first() else {
            return self.source_range.start;
        };
        if disp == 0 {
            return first.src.start;
        }
        for cell in &self.cells {
            if disp == cell.disp.start {
                return cell.src.start;
            }
            if disp > cell.disp.start && disp < cell.disp.end {
                return cell.src.start;
            }
        }
        self.cells
            .last()
            .map(|c| c.src.end)
            .unwrap_or(self.source_range.end)
    }

    /// Display offset for a source offset. Positions in hidden markup map to
    /// the nearest following display boundary.
    pub fn disp_at_source(&self, src: usize, bias: Bias) -> usize {
        if self.cells.is_empty() {
            return 0;
        }
        for cell in &self.cells {
            if src >= cell.src.start && src <= cell.src.end {
                if src == cell.src.start {
                    return cell.disp.start;
                }
                if src == cell.src.end {
                    return cell.disp.end;
                }
                // Inside a multi-byte cluster: interpolate when the cell is a
                // 1:1 character, otherwise use the bias to pick an edge.
                let src_len = cell.src.end - cell.src.start;
                let disp_len = cell.disp.end - cell.disp.start;
                if src_len == disp_len && cell.src.start == cell.disp.start.min(cell.src.start) {
                    let probed = cell.disp.start + (src - cell.src.start);
                    if self.text.is_char_boundary(probed) {
                        return probed;
                    }
                }
                return match bias {
                    Bias::Before => cell.disp.start,
                    Bias::After => cell.disp.end,
                };
            }
        }
        // Source position in a hidden gap: prefer the next cell's start.
        for cell in &self.cells {
            if cell.src.start > src {
                return cell.disp.start;
            }
        }
        self.text.len()
    }

    pub fn cells_for_disp(&self, disp: Range<usize>) -> &[CharCell] {
        if disp.is_empty() || self.cells.is_empty() {
            return &[];
        }
        let start = self
            .cells
            .partition_point(|cell| cell.disp.end <= disp.start);
        let mut end = start;
        while end < self.cells.len() && self.cells[end].disp.start < disp.end {
            end += 1;
        }
        &self.cells[start..end]
    }

    /// Source range covering the given display range (cells clipped to the
    /// selection). Returns `None` when nothing is selected.
    pub fn source_range_for_disp(&self, disp: Range<usize>) -> Option<Range<usize>> {
        let cells = self.cells_for_disp(disp);
        let first = cells.first()?;
        let last = cells.last()?;
        Some(first.src.start..last.src.end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: bool,
    pub raw_html: bool,
}

impl InlineStyle {
    pub fn is_plain(self) -> bool {
        self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanKind {
    Text,
    Code,
    SoftBreak,
    HardBreak,
    InlineHtml,
    Image { src: String, title: String },
    WikiLink { target: String },
}

impl SpanKind {
    pub fn is_exclusive(&self) -> bool {
        match self {
            Self::Code | Self::InlineHtml | Self::Image { .. } | Self::WikiLink { .. } => true,
            Self::Text | Self::SoftBreak | Self::HardBreak => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    /// Display range in `InlineContent::text`.
    pub disp: Range<usize>,
    /// Source range that must be removed when this span is deleted whole
    /// (includes delimiters for code spans, images and wiki links).
    pub outer_src: Range<usize>,
    pub style: InlineStyle,
    pub kind: SpanKind,
    /// Link target for link-styled spans.
    pub link: Option<String>,
    pub link_title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Strong,
    Emphasis,
    Strikethrough,
    Link,
    WikiLink,
    Image,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatRange {
    pub kind: FormatKind,
    pub disp: Range<usize>,
    pub outer_src: Range<usize>,
    /// Source ranges of the markup delimiters of this format.
    pub delims: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub outer_src: Range<usize>,
    pub disp: Range<usize>,
    pub src: String,
    pub title: String,
    pub alt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InlineContent {
    pub text: String,
    /// Ordered, contiguous char cells covering `text`.
    pub cells: Vec<CharCell>,
    pub spans: Vec<InlineSpan>,
    pub formats: Vec<FormatRange>,
    pub images: Vec<InlineImage>,
    pub source_range: Range<usize>,
}

impl InlineContent {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty()
    }

    pub fn snap_disp(&self, disp: usize, bias: Bias) -> usize {
        let disp = disp.min(self.text.len());
        if self.cells.is_empty() {
            return 0;
        }
        let idx = self.cells.partition_point(|cell| cell.disp.end <= disp);
        if let Some(cell) = self.cells.get(idx) {
            if cell.disp.start < disp && disp < cell.disp.end {
                return match bias {
                    Bias::Before => cell.disp.start,
                    Bias::After => cell.disp.end,
                };
            }
        }
        disp
    }

    pub fn cell_at_disp(&self, disp: usize) -> Option<&CharCell> {
        let idx = self.cells.partition_point(|cell| cell.disp.end <= disp);
        self.cells
            .get(idx)
            .filter(|cell| cell.disp.start <= disp && disp < cell.disp.end)
    }

    pub fn span_at_disp(&self, disp: usize) -> Option<usize> {
        self.spans
            .iter()
            .position(|span| span.disp.start <= disp && disp < span.disp.end)
            .or_else(|| {
                if disp == self.text.len() && !self.text.is_empty() {
                    self.spans.len().checked_sub(1)
                } else {
                    None
                }
            })
    }

    pub fn span_by_index(&self, idx: usize) -> Option<&InlineSpan> {
        self.spans.get(idx)
    }

    /// Link destination at a display offset, when the offset falls inside a
    /// link-styled span. The boolean is true for wiki links.
    pub fn link_at_disp(&self, disp: usize) -> Option<(String, bool)> {
        let idx = self.span_at_disp(disp)?;
        let span = &self.spans[idx];
        let dest = span.link.clone()?;
        let is_wiki = matches!(span.kind, SpanKind::WikiLink { .. })
            || self.formats.iter().any(|f| {
                f.kind == FormatKind::WikiLink
                    && f.disp.start <= disp
                    && disp < f.disp.end
            });
        Some((dest, is_wiki))
    }

    pub fn span_content_range(&self, span: &InlineSpan) -> Range<usize> {
        let cells = self.cells_for_disp(span.disp.clone());
        match (cells.first(), cells.last()) {
            (Some(a), Some(b)) => a.src.start..b.src.end,
            _ => span.outer_src.clone(),
        }
    }

    pub fn cell_slice_range(&self, span: &InlineSpan) -> Option<Range<usize>> {
        let start = self
            .cells
            .partition_point(|cell| cell.disp.end <= span.disp.start);
        let mut end = start;
        while end < self.cells.len() && self.cells[end].disp.start < span.disp.end {
            end += 1;
        }
        if start < end {
            Some(start..end)
        } else {
            None
        }
    }

    /// Source offset for a collapsed caret at a display offset, following
    /// ProseMirror-style mark semantics: at a boundary, an inclusive mark to
    /// the left wins; exclusive marks (code, links, images, wiki links) and
    /// line breaks leave the caret outside at the next content start. At the
    /// start of content the following mark wins.
    pub fn caret_source_pos(&self, disp: usize) -> usize {
        let d = self.snap_disp(disp, Bias::After);
        if self.spans.is_empty() {
            return self.source_range.start;
        }
        if d == 0 {
            return self.caret_start_of_span(&self.spans[0]);
        }
        if d >= self.text.len() {
            return self.caret_end_of_span(self.spans.last().expect("spans non-empty"));
        }
        // Interior of a span: map linearly through cells.
        for span in &self.spans {
            if span.disp.start < d && d < span.disp.end {
                return self.cell_boundary_source(d);
            }
        }
        // Boundary between two spans.
        let prev = self
            .spans
            .iter()
            .rev()
            .find(|s| s.disp.end == d);
        let next = self.spans.iter().find(|s| s.disp.start == d);
        match (prev, next) {
            (Some(prev), Some(next)) => match prev.kind {
                SpanKind::SoftBreak | SpanKind::HardBreak => {
                    self.caret_start_of_span(next)
                }
                _ if prev.kind.is_exclusive() || prev.link.is_some() => {
                    next.outer_src.start
                }
                _ => self.caret_end_of_span(prev),
            },
            (None, Some(next)) => self.caret_start_of_span(next),
            (Some(prev), None) => self.caret_end_of_span(prev),
            (None, None) => self.source_range.end,
        }
    }

    fn caret_start_of_span(&self, span: &InlineSpan) -> usize {
        if span.kind.is_exclusive() || span.link.is_some() {
            return span.outer_src.start;
        }
        if matches!(span.kind, SpanKind::SoftBreak | SpanKind::HardBreak) {
            return span.outer_src.start;
        }
        self.span_content_range(span).start
    }

    fn caret_end_of_span(&self, span: &InlineSpan) -> usize {
        if span.kind.is_exclusive() || span.link.is_some() {
            return span.outer_src.end;
        }
        if matches!(span.kind, SpanKind::SoftBreak | SpanKind::HardBreak) {
            return span.outer_src.end;
        }
        self.span_content_range(span).end
    }

    /// Map a display boundary strictly inside a span to the following cell's
    /// source start (skipping hidden line prefixes).
    pub fn cell_boundary_source(&self, disp: usize) -> usize {
        let d = self.snap_disp(disp, Bias::After);
        for cell in &self.cells {
            if cell.disp.start >= d {
                return cell.src.start;
            }
        }
        self.cells
            .last()
            .map(|c| c.src.end)
            .unwrap_or(self.source_range.end)
    }

    pub fn cells_for_disp(&self, disp: Range<usize>) -> &[CharCell] {
        if disp.is_empty() || self.cells.is_empty() {
            return &[];
        }
        let start = self
            .cells
            .partition_point(|cell| cell.disp.end <= disp.start);
        let mut end = start;
        while end < self.cells.len() && self.cells[end].disp.start < disp.end {
            end += 1;
        }
        &self.cells[start..end]
    }

    /// Display offset for a source offset, used to place the caret after a
    /// model change or when converting between views.
    pub fn disp_at_source(&self, src: usize, bias: Bias) -> usize {
        if self.cells.is_empty() {
            return 0;
        }
        for cell in &self.cells {
            if src >= cell.src.start && src <= cell.src.end {
                if src == cell.src.start {
                    return cell.disp.start;
                }
                if src == cell.src.end {
                    return cell.disp.end;
                }
                return match bias {
                    Bias::Before => cell.disp.start,
                    Bias::After => cell.disp.end,
                };
            }
        }
        for cell in &self.cells {
            if cell.src.start > src {
                return cell.disp.start;
            }
        }
        self.text.len()
    }

    /// Plan a rich deletion of the display range as source ranges. Fully
    /// covered spans lose their outer syntax (delimiters, link destinations,
    /// image syntax); partially covered spans lose only the selected cells.
    /// Fully covered inline formats (bold, italic, links, ...) lose their
    /// delimiter bytes. Returned ranges are sorted and merged.
    pub fn deletion_ranges(&self, sel: Range<usize>) -> Vec<Range<usize>> {
        let sel = sel.start.min(self.text.len())..sel.end.min(self.text.len());
        if sel.is_empty() {
            return Vec::new();
        }
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for span in &self.spans {
            let start = span.disp.start.max(sel.start);
            let end = span.disp.end.min(sel.end);
            if start >= end {
                continue;
            }
            let full = start == span.disp.start && end == span.disp.end;
            if full {
                ranges.push(span.outer_src.clone());
            } else {
                for cell in self.cells_for_disp(start..end) {
                    ranges.push(cell.src.clone());
                }
            }
        }
        for format in &self.formats {
            if format.disp.is_empty() {
                continue;
            }
            if format.disp.start >= sel.start && format.disp.end <= sel.end {
                ranges.extend(format.delims.iter().cloned());
            }
        }
        merge_ranges(ranges)
    }

    /// Like [`deletion_ranges`], but keeps the markup of the containing
    /// inline format around the insertion point so replacing selected text
    /// preserves its formatting. Returns `(insert_pos, deletion_ranges)`.
    pub fn replacement_plan(&self, sel: Range<usize>) -> (usize, Vec<Range<usize>>) {
        let sel = self.snap_disp(sel.start, Bias::After)
            ..self.snap_disp(sel.end, Bias::Before);
        if sel.is_empty() {
            return (self.caret_source_pos(sel.start), Vec::new());
        }
        // A span that starts the selection and supports inclusive formatting
        // keeps its delimiters; the replacement text goes inside them.
        let anchor_span = self.spans.iter().find(|span| {
            span.disp.start <= sel.start && sel.start < span.disp.end
        });
        let keep_span = anchor_span.filter(|span| {
            !span.kind.is_exclusive()
                && span.link.is_none()
                && !matches!(span.kind, SpanKind::SoftBreak | SpanKind::HardBreak)
        });
        let first_cell_src = self
            .cells_for_disp(sel.clone())
            .first()
            .map(|c| c.src.start);
        let insert_pos = if let Some(span) = anchor_span {
            if keep_span.is_some() {
                first_cell_src
                    .unwrap_or_else(|| self.span_content_range(span).start)
            } else if sel.start > span.disp.start {
                first_cell_src
                    .unwrap_or_else(|| self.cell_boundary_source(sel.start))
            } else {
                span.outer_src.start
            }
        } else if let Some(next) = self.spans.iter().find(|s| s.disp.start == sel.start) {
            if next.kind.is_exclusive() || next.link.is_some() {
                next.outer_src.start
            } else {
                self.span_content_range(next).start
            }
        } else if let Some(prev) = self.spans.iter().rev().find(|s| s.disp.end == sel.start) {
            if prev.kind.is_exclusive()
                || prev.link.is_some()
                || matches!(prev.kind, SpanKind::SoftBreak | SpanKind::HardBreak)
            {
                prev.outer_src.end
            } else {
                self.span_content_range(prev).end
            }
        } else {
            self.cell_boundary_source(sel.start)
        };
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for span in &self.spans {
            let start = span.disp.start.max(sel.start);
            let end = span.disp.end.min(sel.end);
            if start >= end {
                continue;
            }
            let full = start == span.disp.start && end == span.disp.end;
            let is_keep = keep_span.is_some_and(|k| std::ptr::eq(k, span));
            if full {
                if is_keep {
                    // Delete only the content cells inside the kept span.
                    for cell in self.cells_for_disp(span.disp.clone()) {
                        ranges.push(cell.src.clone());
                    }
                } else {
                    ranges.push(span.outer_src.clone());
                }
            } else {
                for cell in self.cells_for_disp(start..end) {
                    ranges.push(cell.src.clone());
                }
            }
        }
        for format in &self.formats {
            if format.disp.is_empty() {
                continue;
            }
            if format.disp.start >= sel.start && format.disp.end <= sel.end {
                // Keep delimiters of formats that wrap the anchor span, so a
                // replacement keeps its formatting.
                if keep_span.is_some_and(|k| {
                    format.disp.start <= k.disp.start
                        && k.disp.end <= format.disp.end
                }) {
                    continue;
                }
                ranges.extend(format.delims.iter().cloned());
            }
        }
        (insert_pos, merge_ranges(ranges))
    }

    /// Smallest source span that corresponds to a display range (used when
    /// switching from rich to source view).
    pub fn source_bounds_for_disp(&self, sel: Range<usize>) -> Option<Range<usize>> {
        let sel = sel.start.min(self.text.len())..sel.end.min(self.text.len());
        if sel.is_empty() {
            return None;
        }
        let ranges = self.deletion_ranges(sel);
        let first = ranges.first()?;
        let last = ranges.last()?;
        Some(first.start..last.end)
    }
}

pub fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDoc {
    pub blocks: Vec<Block>,
    pub line_ending: LineEnding,
    pub source_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// Core source range for this block.
    pub range: Range<usize>,
    pub quote_depth: u8,
    pub list: Option<ListContext>,
    pub marker: Option<ListMarker>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListContext {
    pub depth: usize,
    pub has_marker: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMarkerKind {
    Bullet,
    Ordered,
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListMarker {
    pub depth: usize,
    pub kind: ListMarkerKind,
    pub number: u64,
    pub checked: bool,
    /// From the start of the line (including indentation) to the start of the
    /// item's content (after the marker, space and optional task marker).
    pub prefix_range: Range<usize>,
    /// The bullet or ordered number token, e.g. `-` or `12.`.
    pub token_range: Range<usize>,
    /// `[ ]` or `[x]` when this is a task item.
    pub task_range: Option<Range<usize>>,
    pub indent_len: usize,
    pub bullet_char: char,
    pub ordered_delim: char,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadingMarker {
    Atx { marker_range: Range<usize> },
    Setext { underline_range: Range<usize> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageBlock {
    pub src: String,
    pub title: String,
    pub alt: String,
    pub outer_range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueKind {
    HtmlBlock,
    Footnote,
    IndentedCode,
    Unparsed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCell {
    /// Pulldown-cmark's cell range (the text between the surrounding pipes,
    /// including typical padding spaces).
    pub range: Range<usize>,
    /// Range of the cell's actual content (excluding one padding space on
    /// each side where present).
    pub content_range: Range<usize>,
    pub content: InlineContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow {
    pub range: Range<usize>,
    pub cells: Vec<TableCell>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub alignments: Vec<TableAlign>,
    pub head: TableRow,
    pub rows: Vec<TableRow>,
    /// Byte range of the delimiter row (`|---|---|`).
    pub delimiter_range: Range<usize>,
    pub full_range: Range<usize>,
}

impl Table {
    pub fn cell(&self, row: usize, col: usize) -> Option<&TableCell> {
        if row == 0 {
            self.head.cells.get(col)
        } else {
            self.rows.get(row - 1).and_then(|r| r.cells.get(col))
        }
    }

    pub fn cell_mut(&mut self, row: usize, col: usize) -> Option<&mut TableCell> {
        if row == 0 {
            self.head.cells.get_mut(col)
        } else {
            self.rows
                .get_mut(row - 1)
                .and_then(|r| r.cells.get_mut(col))
        }
    }

    pub fn row_count(&self) -> usize {
        1 + self.rows.len()
    }

    pub fn column_count(&self) -> usize {
        self.head.cells.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Heading {
        level: u8,
        content: InlineContent,
        marker: HeadingMarker,
    },
    Paragraph {
        content: InlineContent,
        virtual_empty: bool,
    },
    Code {
        info: String,
        content: MappedText,
        content_range: Range<usize>,
        fence_range: Range<usize>,
    },
    Table(Table),
    Rule,
    Opaque {
        kind: OpaqueKind,
    },
    Frontmatter,
    Image(ImageBlock),
}

impl Block {
    pub fn as_paragraph(&self) -> Option<&InlineContent> {
        match &self.kind {
            BlockKind::Paragraph { content, .. } | BlockKind::Heading { content, .. } => {
                Some(content)
            }
            _ => None,
        }
    }
}

impl ParsedDoc {
    pub fn find_block(&self, range_start: usize) -> Option<usize> {
        self.blocks
            .iter()
            .position(|b| b.range.start <= range_start && range_start <= b.range.end)
    }

    pub fn editable_block_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.kind,
                    BlockKind::Paragraph { .. }
                        | BlockKind::Heading { .. }
                        | BlockKind::Code { .. }
                        | BlockKind::Table(_)
                )
            })
            .count()
    }
}
