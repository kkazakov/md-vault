//! Builds display spans with lossless source cells from raw inline nodes.

use std::borrow::Cow;
use std::ops::Range;

use super::model::{
    CharCell, FormatKind, FormatRange, InlineContent, InlineImage, InlineSpan,
    InlineStyle, SpanKind, merge_ranges,
};
use super::raw::{RawKind, RawLinkType, RawNode, RawTag};

enum Op<'a> {
    FormatStart {
        kind: FormatKind,
        range: Range<usize>,
        link: Option<(String, String)>,
        image: Option<(String, String)>,
    },
    FormatEnd,
    Text { text: &'a str, range: Range<usize> },
    Code { text: &'a str, range: Range<usize> },
    InlineHtml { text: &'a str, range: Range<usize> },
    Raw { range: Range<usize> },
    SoftBreak { range: Range<usize> },
    HardBreak { range: Range<usize> },
}

fn flatten<'a>(nodes: &'a [RawNode], out: &mut Vec<Op<'a>>) {
    for node in nodes {
        match &node.kind {
            RawKind::Element { tag, children } => match tag {
                RawTag::Strong => {
                    out.push(Op::FormatStart {
                        kind: FormatKind::Strong,
                        range: node.range.clone(),
                        link: None,
                        image: None,
                    });
                    flatten(children, out);
                    out.push(Op::FormatEnd);
                }
                RawTag::Emphasis => {
                    out.push(Op::FormatStart {
                        kind: FormatKind::Emphasis,
                        range: node.range.clone(),
                        link: None,
                        image: None,
                    });
                    flatten(children, out);
                    out.push(Op::FormatEnd);
                }
                RawTag::Strikethrough => {
                    out.push(Op::FormatStart {
                        kind: FormatKind::Strikethrough,
                        range: node.range.clone(),
                        link: None,
                        image: None,
                    });
                    flatten(children, out);
                    out.push(Op::FormatEnd);
                }
                RawTag::Link {
                    link_type,
                    dest,
                    title,
                } => {
                    let (kind, link) = match link_type {
                        RawLinkType::Wiki { .. } => (
                            FormatKind::WikiLink,
                            Some((dest.clone(), title.clone())),
                        ),
                        _ => (
                            FormatKind::Link,
                            Some((dest.clone(), title.clone())),
                        ),
                    };
                    out.push(Op::FormatStart {
                        kind,
                        range: node.range.clone(),
                        link,
                        image: None,
                    });
                    flatten(children, out);
                    out.push(Op::FormatEnd);
                }
                RawTag::Image { dest, title, .. } => {
                    out.push(Op::FormatStart {
                        kind: FormatKind::Image,
                        range: node.range.clone(),
                        link: None,
                        image: Some((dest.clone(), title.clone())),
                    });
                    flatten(children, out);
                    out.push(Op::FormatEnd);
                }
                RawTag::Other => flatten(children, out),
                _ => {}
            },
            RawKind::Text(text) => out.push(Op::Text {
                text,
                range: node.range.clone(),
            }),
            RawKind::Code(text) => out.push(Op::Code {
                text,
                range: node.range.clone(),
            }),
            RawKind::InlineHtml(text) => out.push(Op::InlineHtml {
                text,
                range: node.range.clone(),
            }),
            RawKind::InlineMath(_) | RawKind::DisplayMath(_) | RawKind::FootnoteReference(_) => {
                out.push(Op::Raw {
                    range: node.range.clone(),
                });
            }
            RawKind::SoftBreak => out.push(Op::SoftBreak {
                range: node.range.clone(),
            }),
            RawKind::HardBreak => out.push(Op::HardBreak {
                range: node.range.clone(),
            }),
            RawKind::TaskListMarker(_) | RawKind::Gap | RawKind::Rule | RawKind::Html(_) => {}
        }
    }
}

struct Frame {
    kind: FormatKind,
    outer: Range<usize>,
    link: Option<(String, String)>,
    image: Option<(String, String)>,
    disp_start: usize,
    content_ranges: Vec<Range<usize>>,
}

struct Builder<'a> {
    source: &'a str,
    text: String,
    cells: Vec<CharCell>,
    spans: Vec<InlineSpan>,
    formats: Vec<FormatRange>,
    images: Vec<InlineImage>,
    frames: Vec<Frame>,
    last_leaf_end: usize,
}

pub(crate) fn build_inline(source: &str, children: &[RawNode]) -> InlineContent {
    let mut ops = Vec::new();
    flatten(children, &mut ops);
    let mut builder = Builder {
        source,
        text: String::new(),
        cells: Vec::new(),
        spans: Vec::new(),
        formats: Vec::new(),
        images: Vec::new(),
        frames: Vec::new(),
        last_leaf_end: 0,
    };
    builder.run(&ops);
    let source_range = if let (Some(first), Some(last)) = (
        builder.spans.first().map(|s| s.outer_src.start),
        builder.spans.last().map(|s| s.outer_src.end),
    ) {
        first..last
    } else if let (Some(first), Some(last)) = (
        builder.images.first().map(|i| i.outer_src.start),
        builder.images.last().map(|i| i.outer_src.end),
    ) {
        first..last
    } else {
        0..0
    };
    InlineContent {
        text: builder.text,
        cells: builder.cells,
        spans: builder.spans,
        formats: builder.formats,
        images: builder.images,
        source_range,
    }
}

impl<'a> Builder<'a> {
    fn current_style(&self) -> InlineStyle {
        let mut style = InlineStyle::default();
        for frame in &self.frames {
            match frame.kind {
                FormatKind::Strong => style.bold = true,
                FormatKind::Emphasis => style.italic = true,
                FormatKind::Strikethrough => style.strikethrough = true,
                FormatKind::Link | FormatKind::WikiLink => style.link = true,
                FormatKind::Image => {}
            }
        }
        style
    }

    fn current_link(&self) -> Option<(String, String)> {
        self.frames.iter().rev().find_map(|f| match f.kind {
            FormatKind::Link | FormatKind::WikiLink => f.link.clone(),
            _ => None,
        })
    }

    fn current_image(&self) -> Option<(String, String)> {
        self.frames.iter().rev().find_map(|f| match f.kind {
            FormatKind::Image => f.image.clone(),
            _ => None,
        })
    }

    fn run(&mut self, ops: &[Op<'a>]) {
        for (idx, op) in ops.iter().enumerate() {
            match op {
                Op::FormatStart {
                    kind,
                    range,
                    link,
                    image,
                } => {
                    self.frames.push(Frame {
                        kind: *kind,
                        outer: range.clone(),
                        link: link.clone(),
                        image: image.clone(),
                        disp_start: self.text.len(),
                        content_ranges: Vec::new(),
                    });
                }
                Op::FormatEnd => {
                    let Some(frame) = self.frames.pop() else {
                        continue;
                    };
                    let disp = frame.disp_start..self.text.len();
                    let delims = delimiter_ranges(&frame.outer, &frame.content_ranges);
                    if frame.kind == FormatKind::Image {
                        let (src, title) =
                            frame.image.clone().unwrap_or_default();
                        let alt = self.text[disp.clone()].to_owned();
                        self.images.push(InlineImage {
                            outer_src: frame.outer.clone(),
                            disp: disp.clone(),
                            src,
                            title,
                            alt,
                        });
                    }
                    if !disp.is_empty() {
                        self.formats.push(FormatRange {
                            kind: frame.kind,
                            disp,
                            outer_src: frame.outer.clone(),
                            delims,
                        });
                    }
                    if let Some(parent) = self.frames.last_mut() {
                        parent.content_ranges.push(frame.outer);
                    }
                }
                Op::Text { text, range } => {
                    self.push_text(text, range);
                }
                Op::Code { text, range } => {
                    self.push_code(text, range);
                }
                Op::InlineHtml { text, range } => {
                    self.push_inline_html(text, range);
                }
                Op::Raw { range } => {
                    self.push_raw(range);
                }
                Op::SoftBreak { range } => {
                    self.push_break(range, false, ops, idx);
                }
                Op::HardBreak { range } => {
                    self.push_break(range, true, ops, idx);
                }
            }
        }
    }

    fn push_span(
        &mut self,
        mut kind: SpanKind,
        mut style: InlineStyle,
        outer: Range<usize>,
        units: Vec<(String, Range<usize>)>,
        raw_html: bool,
    ) {
        if units.is_empty() {
            self.record_leaf(outer);
            return;
        }
        let link = self.current_link();
        if link.is_some() {
            style.link = true;
        }
        style.raw_html = raw_html;
        if let Some((src, title)) = self.current_image() {
            kind = SpanKind::Image { src, title };
        }
        let disp_start = self.text.len();
        for (fragment, src_range) in units {
            let cell_disp_start = self.text.len();
            self.text.push_str(&fragment);
            let cell_disp_end = self.text.len();
            self.cells.push(CharCell {
                disp: cell_disp_start..cell_disp_end,
                src: src_range,
            });
        }
        let disp = disp_start..self.text.len();
        let (link_dest, link_title) = match link {
            Some((dest, title)) => (Some(dest), title),
            None => (None, String::new()),
        };
        // Merge adjacent plain text spans with identical styling.
        if matches!(kind, SpanKind::Text)
            && !style.raw_html
            && let Some(prev) = self.spans.last_mut()
            && matches!(prev.kind, SpanKind::Text)
            && prev.style == style
            && prev.link == link_dest
            && prev.link_title == link_title
            && prev.outer_src.end <= outer.start
            && outer.start - prev.outer_src.end <= 1
            && gap_is_escape(&self.source[prev.outer_src.end..outer.start])
        {
            prev.disp.end = disp.end;
            prev.outer_src.end = outer.end;
            self.record_leaf(outer);
            return;
        }
        self.spans.push(InlineSpan {
            disp,
            outer_src: outer.clone(),
            style,
            kind,
            link: link_dest,
            link_title,
        });
        self.record_leaf(outer);
    }

    fn record_leaf(&mut self, outer: Range<usize>) {
        if let Some(frame) = self.frames.last_mut() {
            frame.content_ranges.push(outer);
        }
    }

    fn push_text(&mut self, expected: &str, range: &Range<usize>) {
        let mut src_start = range.start;
        if range.start > 0
            && self.source.as_bytes().get(range.start - 1) == Some(&b'\\')
            && range.start - 1 >= self.last_leaf_end
        {
            src_start -= 1;
        }
        let units = decode_text_units(self.source, src_start, range.end, expected);
        let style = self.current_style();
        self.push_span(
            SpanKind::Text,
            style,
            src_start..range.end,
            units,
            false,
        );
        self.last_leaf_end = range.end;
    }

    fn push_code(&mut self, expected: &str, range: &Range<usize>) {
        let mut style = self.current_style();
        style.code = true;
        let (display, units) =
            decode_code_span(self.source, range, expected);
        let _ = display;
        self.push_span(
            SpanKind::Code,
            style,
            range.clone(),
            units,
            false,
        );
        self.last_leaf_end = range.end;
    }

    fn push_inline_html(&mut self, expected: &str, range: &Range<usize>) {
        let slice = self.source.get(range.clone()).unwrap_or(expected);
        let mut style = self.current_style();
        style.raw_html = true;
        let units = char_units(slice, range.start);
        self.push_span(
            SpanKind::InlineHtml,
            style,
            range.clone(),
            units,
            true,
        );
        self.last_leaf_end = range.end;
    }

    fn push_raw(&mut self, range: &Range<usize>) {
        let slice = self.source.get(range.clone()).unwrap_or("");
        if slice.is_empty() {
            return;
        }
        let style = self.current_style();
        let units = char_units(slice, range.start);
        self.push_span(SpanKind::Text, style, range.clone(), units, false);
        self.last_leaf_end = range.end;
    }

    fn push_break(&mut self, range: &Range<usize>, hard: bool, ops: &[Op<'a>], idx: usize) {
        let next_start = ops[idx + 1..]
            .iter()
            .find_map(|op| match op {
                Op::FormatEnd => None,
                Op::FormatStart { range, .. }
                | Op::Text { range, .. }
                | Op::Code { range, .. }
                | Op::InlineHtml { range, .. }
                | Op::Raw { range }
                | Op::SoftBreak { range }
                | Op::HardBreak { range } => Some(range.start),
            })
            .unwrap_or(self.source.len());
        let mut prefix_end = range.end.min(self.source.len());
        while prefix_end < next_start
            && matches!(
                self.source.as_bytes().get(prefix_end),
                Some(b' ') | Some(b'\t') | Some(b'>')
            )
        {
            prefix_end += 1;
        }
        let cell_src = range.start..prefix_end;
        let style = self.current_style();
        let kind = if hard {
            SpanKind::HardBreak
        } else {
            SpanKind::SoftBreak
        };
        let display = if hard { "\n" } else { " " };
        let unit = vec![(display.to_owned(), cell_src.clone())];
        self.push_span(kind, style, cell_src.clone(), unit, false);
        self.last_leaf_end = prefix_end;
    }
}

fn gap_is_escape(gap: &str) -> bool {
    gap.is_empty() || gap == "\\"
}

/// Decode text event source bytes into display units. Handles backslash
/// escapes and HTML entities; falls back to an atomic mapping when the
/// decoded output differs from the parser's event text.
fn decode_text_units(
    source: &str,
    src_start: usize,
    end: usize,
    expected: &str,
) -> Vec<(String, Range<usize>)> {
    if src_start >= end {
        return Vec::new();
    }
    let mut units: Vec<(String, Range<usize>)> = Vec::new();
    let mut i = src_start;
    while i < end {
        let Some(c) = source[i..end].chars().next() else {
            break;
        };
        let len = c.len_utf8();
        if c == '\\' && i + 1 < end {
            if let Some(next) = source[i + 1..end].chars().next()
                && next.is_ascii_punctuation()
            {
                let nlen = next.len_utf8();
                units.push((next.to_string(), i..i + 1 + nlen));
                i += 1 + nlen;
                continue;
            }
            units.push(("\\".to_owned(), i..i + 1));
            i += 1;
            continue;
        }
        if c == '&' && let Some(rel_semi) = source[i..end].find(';') {
            if rel_semi <= 32 {
                let entity_end = i + rel_semi + 1;
                let entity = &source[i..entity_end];
                let decoded: Cow<'_, str> =
                    html_escape::decode_html_entities(entity);
                if decoded != Cow::Borrowed(entity) && !decoded.is_empty() {
                    units.push((decoded.into_owned(), i..entity_end));
                    i = entity_end;
                    continue;
                }
            }
            units.push(("&".to_owned(), i..i + 1));
            i += 1;
            continue;
        }
        if c == '\r' {
            if source.as_bytes().get(i + 1) == Some(&b'\n') && i + 2 <= end {
                units.push((" ".to_owned(), i..i + 2));
                i += 2;
            } else {
                units.push((" ".to_owned(), i..i + 1));
                i += 1;
            }
            continue;
        }
        units.push((c.to_string(), i..i + len));
        i += len;
    }
    let joined: String = units.iter().map(|(s, _)| s.as_str()).collect();
    if joined == expected {
        units
    } else if expected.is_empty() {
        Vec::new()
    } else {
        vec![(expected.to_owned(), src_start..end)]
    }
}

fn char_units(slice: &str, base: usize) -> Vec<(String, Range<usize>)> {
    let mut units = Vec::new();
    let mut offset = base;
    for c in slice.chars() {
        let len = c.len_utf8();
        units.push((c.to_string(), offset..offset + len));
        offset += len;
    }
    units
}

fn decode_code_span(
    source: &str,
    range: &Range<usize>,
    expected: &str,
) -> (String, Vec<(String, Range<usize>)>) {
    let slice = &source[range.clone()];
    let open_run = slice.bytes().take_while(|&b| b == b'`').count();
    let close_run = slice.bytes().rev().take_while(|&b| b == b'`').count();
    let content_range = if open_run > 0
        && close_run >= open_run
        && slice.len() >= open_run + close_run
    {
        (range.start + open_run)..(range.end - open_run)
    } else {
        range.clone()
    };
    let mut units: Vec<(String, Range<usize>)> = Vec::new();
    let mut i = content_range.start;
    while i < content_range.end {
        let Some(c) = source[i..content_range.end].chars().next() else {
            break;
        };
        let len = c.len_utf8();
        if c == '\r' {
            if source.as_bytes().get(i + 1) == Some(&b'\n') && i + 2 <= content_range.end {
                units.push((" ".to_owned(), i..i + 2));
                i += 2;
            } else {
                units.push((" ".to_owned(), i..i + 1));
                i += 1;
            }
        } else if c == '\n' {
            units.push((" ".to_owned(), i..i + 1));
            i += 1;
        } else {
            units.push((c.to_string(), i..i + len));
            i += len;
        }
    }
    // CommonMark strips one padding space when content starts and ends with
    // a space and is not entirely spaces.
    let starts_space = units.first().is_some_and(|(s, _)| s == " ");
    let ends_space = units.last().is_some_and(|(s, _)| s == " ");
    let all_spaces = units.iter().all(|(s, _)| s == " ");
    if starts_space && ends_space && !all_spaces && units.len() >= 2 {
        units.remove(0);
        units.pop();
    }
    let joined: String = units.iter().map(|(s, _)| s.as_str()).collect();
    if joined != expected && !units.is_empty() {
        let display = expected.to_owned();
        return (
            display.clone(),
            vec![(display, content_range)],
        );
    }
    (joined, units)
}

fn delimiter_ranges(outer: &Range<usize>, children: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut clipped: Vec<Range<usize>> = children
        .iter()
        .filter_map(|r| {
            let start = r.start.max(outer.start);
            let end = r.end.min(outer.end);
            (start < end).then_some(start..end)
        })
        .collect();
    clipped = merge_ranges(clipped);
    let mut delims = Vec::new();
    let mut cursor = outer.start;
    for child in clipped {
        if child.start > cursor {
            delims.push(cursor..child.start);
        }
        cursor = cursor.max(child.end);
    }
    if cursor < outer.end {
        delims.push(cursor..outer.end);
    }
    delims
}
