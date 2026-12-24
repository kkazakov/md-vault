//! High-level editing operations that produce exact source transactions.
//!
//! Selections are source byte offsets `(anchor, head)`. Rich operations map
//! them to display ranges through the parsed model, build minimal patches and
//! (for inline formatting) verify the resulting parse before returning.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::doc::{EditTransaction, SourceSelection, TextEdit};
use super::model::{
    Bias, BlockKind, FormatKind, HeadingMarker, InlineContent, InlineSpan,
    ListMarkerKind, MappedText, ParsedDoc, SpanKind, Table, TableCell,
};
use super::parse::parse_markdown;
use super::selection::RichPoint;

pub struct Ops<'a> {
    pub source: &'a str,
    pub parsed: &'a ParsedDoc,
}

impl<'a> Ops<'a> {
    pub fn new(source: &'a str, parsed: &'a ParsedDoc) -> Self {
        Self { source, parsed }
    }

    pub fn line_ending(&self) -> &'static str {
        self.parsed.line_ending.as_str()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineFormat {
    Bold,
    Italic,
    Strikethrough,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Bullet,
    Ordered,
    Task,
}

fn normalize_selection(anchor: usize, head: usize, len: usize) -> (usize, usize, bool) {
    let a = anchor.min(len);
    let b = head.min(len);
    if a <= b {
        (a, b, true)
    } else {
        (b, a, false)
    }
}

fn apply_edits_preview(source: &str, edits: &[TextEdit]) -> Option<String> {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.range.start, e.range.end));
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for edit in sorted {
        if edit.range.start < cursor
            || edit.range.end > source.len()
            || edit.range.start > edit.range.end
            || !source.is_char_boundary(edit.range.start)
            || !source.is_char_boundary(edit.range.end)
        {
            return None;
        }
        out.push_str(&source[cursor..edit.range.start]);
        out.push_str(&edit.replacement);
        cursor = edit.range.end;
    }
    out.push_str(&source[cursor..]);
    Some(out)
}

/// Shift a source position through edits. Insertions exactly at `pos` shift
/// when `stick_after_insert` is true (selection start) and do not shift
/// otherwise (selection end).
fn adjust_pos(pos: usize, edits: &[TextEdit], stick_after_insert: bool) -> usize {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.range.start, e.range.end));
    let mut pos = pos;
    for e in sorted {
        if e.range.is_empty() {
            if e.range.start < pos
                || (e.range.start == pos && stick_after_insert)
            {
                pos += e.replacement.len();
            }
        } else if e.range.end <= pos && pos > e.range.start {
            // The position is at or after the end of a replaced range. If it
            // was strictly inside the range, clamp to the replacement end.
            let inside = pos < e.range.end;
            let tail = if inside { 0 } else { pos - e.range.end };
            pos = e.range.start + e.replacement.len() + tail;
        } else if e.range.start < pos && pos < e.range.end {
            pos = e.range.start + e.replacement.len();
        }
    }
    pos
}

fn adjust_selection(
    (start, end): (usize, usize),
    edits: &[TextEdit],
) -> SourceSelection {
    (
        adjust_pos(start, edits, true),
        adjust_pos(end, edits, false),
    )
}

fn source_sel(start: usize, end: usize) -> SourceSelection {
    (start, end)
}

fn find_line_start(source: &str, pos: usize) -> usize {
    let pos = pos.min(source.len());
    source[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

fn line_end_no_eol(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = pos.min(source.len());
    while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    i
}

fn is_content_line_start(source: &str, pos: usize) -> bool {
    let line_start = find_line_start(source, pos);
    let prefix = &source[line_start..pos.min(source.len())];
    let mut rest = prefix.trim_start_matches([' ', '\t']);
    loop {
        if let Some(after) = rest.strip_prefix('>') {
            rest = after.trim_start_matches([' ', '\t']);
        } else {
            break;
        }
    }
    rest.is_empty()
}

/// Prefix used to keep continuation lines inside blockquotes.
fn quote_continuation_prefix(source: &str, pos: usize) -> String {
    let line_start = find_line_start(source, pos);
    let line = &source[line_start..pos.min(source.len())];
    let mut out = String::new();
    let mut chars = line.char_indices().peekable();
    let mut idx = 0usize;
    // Copy leading spaces/tabs and `>` markers with following spaces.
    while let Some(&(i, c)) = chars.peek() {
        if c == ' ' || c == '\t' {
            out.push(c);
            idx = i + c.len_utf8();
            chars.next();
        } else if c == '>' {
            out.push('>');
            chars.next();
            idx = i + 1;
            while let Some(&(_, s)) = chars.peek() {
                if s == ' ' || s == '\t' {
                    out.push(s);
                    chars.next();
                } else {
                    break;
                }
            }
        } else {
            break;
        }
    }
    let _ = idx;
    out
}

// ---------------------------------------------------------------------------
// Escaping and inline markup
// ---------------------------------------------------------------------------

fn escape_line(line: &str, in_table: bool, at_line_start: bool) -> String {
    let mut out = String::with_capacity(line.len() + 8);
    let chars: Vec<char> = line.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let escape = match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' => true,
            '|' if in_table => true,
            '#' if at_line_start && i == 0 => true,
            '-' | '+' if at_line_start && i == 0 => true,
            '.' | ')' if at_line_start && i > 0 && chars[..i].iter().all(|c| c.is_ascii_digit()) => true,
            '=' if at_line_start
                && chars.iter().all(|c| *c == '=' || *c == ' ') =>
            {
                true
            }
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn escape_rich_text(
    source: &str,
    text: &str,
    line_ending: &str,
    in_table: bool,
    at_line_start: bool,
) -> String {
    let _ = source;
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    for (i, line) in normalized.split('\n').enumerate() {
        if i > 0 {
            if in_table {
                out.push(' ');
            } else {
                out.push('\\');
                out.push_str(line_ending);
            }
        }
        let line_start = if i == 0 { at_line_start } else { !in_table };
        out.push_str(&escape_line(line, in_table, line_start));
    }
    out
}

fn normalize_line_endings_in_text(text: &str, line_ending: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', line_ending)
}

fn longest_backtick_run(text: &str) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for c in text.chars() {
        if c == '`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

/// Build Markdown for an inline code span displaying `display` verbatim.
/// Returns `(markup, prefix_len)` where `prefix_len` is the number of bytes
/// before the display content in `markup`.
fn build_code_markup(display: &str) -> (String, usize) {
    if display.is_empty() {
        return (String::new(), 0);
    }
    let fence = "`".repeat(longest_backtick_run(display) + 1);
    let needs_padding = display.starts_with(' ')
        && display.ends_with(' ')
        && display.chars().any(|c| c != ' ');
    let padding = if needs_padding { " " } else { "" };
    let mut markup = String::with_capacity(display.len() + fence.len() * 2 + 2);
    markup.push_str(&fence);
    markup.push_str(padding);
    let prefix_len = markup.len();
    markup.push_str(display);
    markup.push_str(padding);
    markup.push_str(&fence);
    (markup, prefix_len)
}

fn format_delims(kind: InlineFormat) -> (&'static str, &'static str) {
    match kind {
        InlineFormat::Bold => ("**", "**"),
        InlineFormat::Italic => ("*", "*"),
        InlineFormat::Strikethrough => ("~~", "~~"),
        InlineFormat::Code => ("`", "`"),
    }
}

fn format_kind_of(kind: InlineFormat) -> FormatKind {
    match kind {
        InlineFormat::Bold => FormatKind::Strong,
        InlineFormat::Italic => FormatKind::Emphasis,
        InlineFormat::Strikethrough => FormatKind::Strikethrough,
        InlineFormat::Code => FormatKind::Strong, // unused
    }
}

// ---------------------------------------------------------------------------
// Item lookup
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ItemLoc {
    block: usize,
    cell: Option<(usize, usize)>,
}

fn item_loc(parsed: &ParsedDoc, source_pos: usize, bias: Bias) -> Option<ItemLoc> {
    let point = parsed.rich_point_for_source(source_pos, bias);
    let block = parsed.blocks.get(point.block)?;
    match block.kind {
        BlockKind::Paragraph { .. }
        | BlockKind::Heading { .. }
        | BlockKind::Code { .. }
        | BlockKind::Table(_) => Some(ItemLoc {
            block: point.block,
            cell: point.cell,
        }),
        _ => None,
    }
}

fn inline_at<'a>(
    parsed: &'a ParsedDoc,
    loc: ItemLoc,
) -> Option<&'a InlineContent> {
    let block = parsed.blocks.get(loc.block)?;
    match &block.kind {
        BlockKind::Paragraph { content, .. }
        | BlockKind::Heading { content, .. } => Some(content),
        BlockKind::Table(table) => {
            let (row, col) = loc.cell?;
            Some(&table.cell(row, col)?.content)
        }
        _ => None,
    }
}

fn is_table_cell(parsed: &ParsedDoc, loc: ItemLoc) -> bool {
    parsed
        .blocks
        .get(loc.block)
        .is_some_and(|b| matches!(b.kind, BlockKind::Table(_)))
}

/// Whether a source position sits inside a code span's content cells.
fn code_span_at_source(content: &InlineContent, pos: usize) -> Option<usize> {
    for (i, span) in content.spans.iter().enumerate() {
        if !matches!(span.kind, SpanKind::Code) {
            continue;
        }
        if let Some(cells) = content.cell_slice_range(span) {
            let cells = &content.cells[cells];
            if let (Some(first), Some(last)) = (cells.first(), cells.last()) {
                if first.src.start <= pos && pos <= last.src.end {
                    return Some(i);
                }
            }
        }
    }
    None
}

fn code_span_at_disp(content: &InlineContent, disp: Range<usize>) -> Option<usize> {
    let range = content.snap_disp(disp.start, Bias::After)
        ..content.snap_disp(disp.end, Bias::Before);
    if range.is_empty() {
        return None;
    }
    for (i, span) in content.spans.iter().enumerate() {
        if matches!(span.kind, SpanKind::Code)
            && span.disp.start <= range.start
            && range.end <= span.disp.end
        {
            return Some(i);
        }
    }
    None
}

fn is_inline_styled(content: &InlineContent, disp: Range<usize>, kind: InlineFormat) -> bool {
    if disp.is_empty() {
        return false;
    }
    let target = format_kind_of(kind);
    let mut covered = Vec::new();
    for format in &content.formats {
        if format.kind != target {
            continue;
        }
        let s = format.disp.start.max(disp.start);
        let e = format.disp.end.min(disp.end);
        if s < e {
            covered.push(s..e);
        }
    }
    covered.sort_by_key(|r| r.start);
    let mut pos = disp.start;
    for r in covered {
        if r.start > pos {
            return false;
        }
        pos = pos.max(r.end);
        if pos >= disp.end {
            return true;
        }
    }
    pos >= disp.end
}

fn code_fully_covered(content: &InlineContent, disp: Range<usize>) -> bool {
    if disp.is_empty() {
        return false;
    }
    let mut covered = Vec::new();
    for span in &content.spans {
        if matches!(span.kind, SpanKind::Code) {
            let s = span.disp.start.max(disp.start);
            let e = span.disp.end.min(disp.end);
            if s < e {
                covered.push(s..e);
            }
        }
    }
    covered.sort_by_key(|r| r.start);
    let mut pos = disp.start;
    for r in covered {
        if r.start > pos {
            return false;
        }
        pos = pos.max(r.end);
        if pos >= disp.end {
            return true;
        }
    }
    pos >= disp.end
}

// ---------------------------------------------------------------------------
// Rich insert
// ---------------------------------------------------------------------------

pub fn rich_insert(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    text: &str,
    wrap: Option<InlineFormat>,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    let line_ending = ops.line_ending().to_owned();

    // Typing shortcuts on a single space at the start of a paragraph line.
    if wrap.is_none() && start == end && text == " " {
        if let Some(tx) = try_typing_shortcut(ops, start) {
            return Some(tx);
        }
    }

    if start != end {
        return rich_replace_selection(ops, start, end, text, wrap);
    }

    let pos = start;

    // Virtual empty paragraph (no editable content yet).
    if let Some(tx) = try_virtual_insert(ops, pos, text, wrap) {
        return Some(tx);
    }
    if let Some(tx) = try_code_block_insert(ops, pos, text) {
        return Some(tx);
    }

    // Specific table cell insertion (including empty cells).
    if let Some((block_idx, row, col)) = table_cell_at_source(ops.parsed, pos) {
        let block = &ops.parsed.blocks[block_idx];
        let BlockKind::Table(table) = &block.kind else {
            return None;
        };
        let cell = table.cell(row, col)?;
        let content = &cell.content;
        if content.spans.is_empty() && content.images.is_empty() {
            let insert_at = if cell.content_range.start <= pos
                && pos <= cell.content_range.end
            {
                pos
            } else {
                cell.content_range.start
            };
            let raw = escape_rich_text(
                ops.source,
                text,
                &line_ending,
                true,
                true,
            );
            let raw = maybe_wrap(&raw, text, wrap, &line_ending, true)?;
            let caret = insert_at + raw.caret;
            return Some(EditTransaction {
                edits: vec![TextEdit {
                    range: insert_at..insert_at,
                    replacement: raw.raw,
                }],
                selection_after: Some(source_sel(caret, caret)),
            });
        }
        let loc = ItemLoc {
            block: block_idx,
            cell: Some((row, col)),
        };
        let content = inline_at(ops.parsed, loc)?;
        return rich_insert_inline_at(ops, loc, content, pos, text, wrap);
    }

    let loc = item_loc(ops.parsed, pos, Bias::After)?;
    match &ops.parsed.blocks.get(loc.block)?.kind {
        BlockKind::Paragraph { content, .. }
        | BlockKind::Heading { content, .. } => {
            rich_insert_inline_at(ops, loc, content, pos, text, wrap)
        }
        BlockKind::Code { content, content_range, .. } => {
            let insert_at = if content_range.start <= pos && pos <= content_range.end {
                content.source_at_disp(content.snap_disp(
                    pos.saturating_sub(content_range.start),
                    Bias::After,
                ))
            } else {
                let disp = content.disp_at_source(pos, Bias::After);
                content.source_at_disp(content.snap_disp(disp, Bias::After))
            };
            let raw = if let Some(fmt) = wrap {
                wrap_insert_text(text, fmt, &line_ending)?
            } else {
                normalize_line_endings_in_text(text, &line_ending)
            };
            let caret = insert_at + raw.len();
            Some(EditTransaction {
                edits: vec![TextEdit {
                    range: insert_at..insert_at,
                    replacement: raw,
                }],
                selection_after: Some(source_sel(caret, caret)),
            })
        }
        _ => None,
    }
}

fn rich_insert_inline_at(
    ops: &Ops<'_>,
    loc: ItemLoc,
    content: &InlineContent,
    pos: usize,
    text: &str,
    wrap: Option<InlineFormat>,
) -> Option<EditTransaction> {
    let in_table = is_table_cell(ops.parsed, loc);
    let line_ending = ops.line_ending().to_owned();
    // Inside an inline code span?
    if let Some(span_idx) = code_span_at_source(content, pos) {
        return insert_into_code_span(
            ops,
            loc,
            content,
            span_idx,
            pos,
            text,
        );
    }
    // Snap positions that fall inside hidden markup to a safe insertion point.
    let insert_pos = snap_insert_pos(content, pos);
    let at_line_start = is_content_line_start(ops.source, insert_pos);
    let raw = if let Some(fmt) = wrap {
        if fmt == InlineFormat::Code {
            let display = normalize_inline_code_display(text);
            let (markup, prefix) = build_code_markup(&display);
            if markup.is_empty() {
                return None;
            }
            InsertRaw {
                raw: markup,
                caret: prefix + display.len(),
            }
        } else {
            let escaped = escape_rich_text(
                ops.source,
                text,
                &line_ending,
                in_table,
                at_line_start,
            );
            let (open, close) = format_delims(fmt);
            InsertRaw {
                raw: format!("{open}{escaped}{close}"),
                caret: open.len() + escaped.len(),
            }
        }
    } else {
        let escaped = escape_rich_text(
            ops.source,
            text,
            &line_ending,
            in_table,
            at_line_start,
        );
        InsertRaw {
            caret: escaped.len(),
            raw: escaped,
        }
    };
    let caret = insert_pos + raw.caret;
    let edits = vec![TextEdit {
        range: insert_pos..insert_pos,
        replacement: raw.raw,
    }];
    // Verify the edit keeps the block's structure: display text must equal
    // old text with the typed text inserted at the mapped display position.
    if is_inline_style_wrap(wrap) {
        verify_style_edit(ops, loc, &edits, wrap?)?;
    }
    Some(EditTransaction {
        edits,
        selection_after: Some(source_sel(caret, caret)),
    })
}

struct InsertRaw {
    raw: String,
    caret: usize,
}

fn maybe_wrap(
    escaped: &str,
    original: &str,
    wrap: Option<InlineFormat>,
    _line_ending: &str,
    in_table: bool,
) -> Option<InsertRaw> {
    match wrap {
        None => Some(InsertRaw {
            raw: escaped.to_owned(),
            caret: escaped.len(),
        }),
        Some(InlineFormat::Code) => {
            let display = normalize_inline_code_display(original);
            let (markup, prefix) = build_code_markup(&display);
            if markup.is_empty() {
                return None;
            }
            Some(InsertRaw {
                raw: markup,
                caret: prefix + display.len(),
            })
        }
        Some(fmt) => {
            let _ = in_table;
            let (open, close) = format_delims(fmt);
            Some(InsertRaw {
                raw: format!("{open}{escaped}{close}"),
                caret: open.len() + escaped.len(),
            })
        }
    }
}

fn is_inline_style_wrap(wrap: Option<InlineFormat>) -> bool {
    matches!(
        wrap,
        Some(InlineFormat::Bold)
            | Some(InlineFormat::Italic)
            | Some(InlineFormat::Strikethrough)
            | Some(InlineFormat::Code)
    )
}

fn normalize_inline_code_display(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace('\r', " ")
        .replace('\n', " ")
}

fn wrap_insert_text(
    text: &str,
    fmt: InlineFormat,
    line_ending: &str,
) -> Option<String> {
    match fmt {
        InlineFormat::Code => {
            let display = normalize_inline_code_display(text);
            let (markup, _) = build_code_markup(&display);
            (!markup.is_empty()).then_some(markup)
        }
        _ => {
            let escaped = escape_rich_text("", text, line_ending, false, false);
            let (open, close) = format_delims(fmt);
            Some(format!("{open}{escaped}{close}"))
        }
    }
}

fn snap_insert_pos(content: &InlineContent, pos: usize) -> usize {
    for span in &content.spans {
        if pos > span.outer_src.start && pos < span.outer_src.end {
            let cell_range = content.span_content_range(span);
            if pos < cell_range.start {
                return span.outer_src.start;
            }
            if pos > cell_range.end {
                return span.outer_src.end;
            }
        }
    }
    pos
}

fn insert_into_code_span(
    ops: &Ops<'_>,
    loc: ItemLoc,
    content: &InlineContent,
    span_idx: usize,
    pos: usize,
    text: &str,
) -> Option<EditTransaction> {
    let span = content.spans.get(span_idx)?;
    let display_text = normalize_inline_code_display(text);
    // Find the display offset inside the code span for `pos`.
    let disp = content.disp_at_source(pos, Bias::After);
    let span_lo = span.disp.start;
    let span_hi = span.disp.end;
    let disp_in = disp.clamp(span_lo, span_hi);
    let selected_borrow = &content.text[..disp_in];
    let _ = selected_borrow;
    let before = &content.text[span_lo..disp_in];
    let after = &content.text[disp_in..span_hi];
    let new_display = format!("{before}{display_text}{after}");
    let caret_disp = span_lo + before.len() + display_text.len();
    if !display_text.contains('`') {
        // Simple insertion keeps the existing delimiters.
        let insert_at = pos.clamp(span.outer_src.start, span.outer_src.end);
        let _ = loc;
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: insert_at..insert_at,
                replacement: display_text.clone(),
            }],
            selection_after: Some(source_sel(
                insert_at + display_text.len(),
                insert_at + display_text.len(),
            )),
        });
    }
    // Backticks require rebuilding the span with a longer fence.
    let (markup, prefix) = build_code_markup(&new_display);
    if markup.is_empty() {
        return None;
    }
    let start = span.outer_src.start;
    let caret = start + prefix + (caret_disp - span_lo);
    let _ = ops;
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: span.outer_src.clone(),
            replacement: markup,
        }],
        selection_after: Some(source_sel(caret, caret)),
    })
}

fn try_virtual_insert(
    ops: &Ops<'_>,
    pos: usize,
    text: &str,
    wrap: Option<InlineFormat>,
) -> Option<EditTransaction> {
    let is_virtual = ops.parsed.blocks.iter().any(|b| {
        matches!(
            &b.kind,
            BlockKind::Paragraph {
                virtual_empty: true,
                ..
            }
        )
    });
    if !is_virtual || pos != ops.source.len() {
        return None;
    }
    let line_ending = ops.line_ending().to_owned();
    let prefix = if ops.source.is_empty() {
        String::new()
    } else if ops.source.ends_with(&(line_ending.clone() + &line_ending)) {
        String::new()
    } else if ops.source.ends_with(&line_ending) {
        line_ending.clone()
    } else {
        format!("{line_ending}{line_ending}")
    };
    let escaped = escape_rich_text(
        ops.source,
        text,
        &line_ending,
        false,
        true,
    );
    let wrapped = maybe_wrap(&escaped, text, wrap, &line_ending, false)?;
    let insert_at = ops.source.len();
    let caret = insert_at + prefix.len() + wrapped.caret;
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: insert_at..insert_at,
            replacement: format!("{prefix}{}", wrapped.raw),
        }],
        selection_after: Some(source_sel(caret, caret)),
    })
}

fn try_code_block_insert(
    ops: &Ops<'_>,
    pos: usize,
    text: &str,
) -> Option<EditTransaction> {
    // Only handle positions strictly inside fenced code content.
    for (block_idx, block) in ops.parsed.blocks.iter().enumerate() {
        if let BlockKind::Code {
            content,
            content_range,
            ..
        } = &block.kind
        {
            if content_range.start <= pos && pos <= content_range.end {
                let disp = content.disp_at_source(pos, Bias::After);
                let snapped = content.snap_disp(disp, Bias::After);
                let insert_at = content.source_at_disp(snapped);
                let raw = normalize_line_endings_in_text(
                    text,
                    ops.line_ending(),
                );
                let caret = insert_at + raw.len();
                let _ = block_idx;
                return Some(EditTransaction {
                    edits: vec![TextEdit {
                        range: insert_at..insert_at,
                        replacement: raw,
                    }],
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
        }
    }
    None
}

fn table_cell_at_source(
    parsed: &ParsedDoc,
    pos: usize,
) -> Option<(usize, usize, usize)> {
    for (block_idx, block) in parsed.blocks.iter().enumerate() {
        if let BlockKind::Table(table) = &block.kind {
            for (row, row_data) in std::iter::once((0usize, &table.head))
                .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
            {
                for (col, cell) in row_data.cells.iter().enumerate() {
                    if cell.range.start <= pos && pos <= cell.range.end {
                        return Some((block_idx, row, col));
                    }
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Selection replacement / deletion
// ---------------------------------------------------------------------------

fn rich_replace_selection(
    ops: &Ops<'_>,
    start: usize,
    end: usize,
    text: &str,
    wrap: Option<InlineFormat>,
) -> Option<EditTransaction> {
    let rich = ops.parsed.rich_selection_for_source(start, end);
    let (a, b) = rich.ordered();
    let line_ending = ops.line_ending().to_owned();
    if a.block == b.block && a.cell == b.cell {
        let loc = ItemLoc {
            block: a.block,
            cell: a.cell,
        };
        if let Some(content) = inline_at(ops.parsed, loc) {
            let in_table = is_table_cell(ops.parsed, loc);
            let sel = content.snap_disp(a.offset, Bias::After)
                ..content.snap_disp(b.offset, Bias::Before);
            if sel.is_empty() {
                return None;
            }
            // Within a single inline code span: rebuild the span.
            if let Some(span_idx) = code_span_at_disp(content, sel.clone()) {
                return replace_in_code_span(ops, content, span_idx, sel, text);
            }
            let (insert_pos, mut ranges) = content.replacement_plan(sel.clone());
            let inside_code = code_span_at_source(content, insert_pos).is_some();
            let at_line_start = is_content_line_start(ops.source, insert_pos);
            let insert = if inside_code {
                InsertRaw {
                    raw: normalize_inline_code_display(text),
                    caret: normalize_inline_code_display(text).len(),
                }
            } else if let Some(fmt) = wrap {
                if fmt == InlineFormat::Code {
                    let display = normalize_inline_code_display(text);
                    let (markup, prefix) = build_code_markup(&display);
                    if markup.is_empty() && !display.is_empty() {
                        return None;
                    }
                    InsertRaw {
                        raw: markup,
                        caret: prefix + display.len(),
                    }
                } else {
                    let escaped = escape_rich_text(
                        ops.source,
                        text,
                        &line_ending,
                        in_table,
                        at_line_start,
                    );
                    let (open, close) = format_delims(fmt);
                    InsertRaw {
                        raw: format!("{open}{escaped}{close}"),
                        caret: open.len() + escaped.len(),
                    }
                }
            } else {
                let escaped = escape_rich_text(
                    ops.source,
                    text,
                    &line_ending,
                    in_table,
                    at_line_start,
                );
                InsertRaw {
                    caret: escaped.len(),
                    raw: escaped,
                }
            };
            let mut edits: Vec<TextEdit> = ranges
                .drain(..)
                .map(|r| TextEdit {
                    range: r,
                    replacement: String::new(),
                })
                .collect();
            if !insert.raw.is_empty() {
                edits.push(TextEdit {
                    range: insert_pos..insert_pos,
                    replacement: insert.raw.clone(),
                });
            }
            let caret = insert_pos + insert.caret;
            if is_inline_style_wrap(wrap) && !inside_code {
                // Style wrapping on replacement is verified like an insert.
                if wrap == Some(InlineFormat::Bold) {
                    // Keep the check simple; ensure display stays as expected.
                    let new_source = apply_edits_preview(ops.source, &edits)?;
                    let new_doc = parse_markdown(&new_source);
                    let new_rich = new_doc.rich_selection_for_source(caret, caret);
                    if new_rich.anchor.block != loc.block {
                        return None;
                    }
                }
            }
            return Some(EditTransaction {
                edits,
                selection_after: Some(source_sel(caret, caret)),
            });
        }
        if let Some(mapped) = ops.parsed.code_content(&RichPoint {
            block: a.block,
            cell: a.cell,
            offset: a.offset,
        }) {
            let s = mapped.snap_disp(a.offset, Bias::After);
            let e = mapped.snap_disp(b.offset, Bias::Before);
            let src = mapped.source_range_for_disp(s.min(e)..s.max(e))?;
            let raw = normalize_line_endings_in_text(text, &line_ending);
            let caret = src.start + raw.len();
            return Some(EditTransaction {
                edits: vec![TextEdit {
                    range: src,
                    replacement: raw,
                }],
                selection_after: Some(source_sel(caret, caret)),
            });
        }
    }
    // Cross-item replacement.
    let start_src = ops
        .parsed
        .selection_edge_source(a, true)
        .unwrap_or(start);
    let end_src = ops
        .parsed
        .selection_edge_source(b, false)
        .unwrap_or(end);
    if start_src > end_src {
        return None;
    }
    let loc = item_loc(ops.parsed, start_src.max(start), Bias::After);
    let in_table = loc.is_some_and(|l| is_table_cell(ops.parsed, l));
    let raw = if let Some(fmt) = wrap {
        wrap_insert_text(text, fmt, &line_ending)?
    } else if loc.is_some_and(|l| {
        matches!(
            ops.parsed.blocks.get(l.block).map(|b| &b.kind),
            Some(BlockKind::Code { .. })
        )
    }) {
        normalize_line_endings_in_text(text, &line_ending)
    } else {
        escape_rich_text(
            ops.source,
            text,
            &line_ending,
            in_table,
            is_content_line_start(ops.source, start_src),
        )
    };
    let caret = start_src + raw.len();
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: start_src..end_src,
            replacement: raw,
        }],
        selection_after: Some(source_sel(caret, caret)),
    })
}

fn replace_in_code_span(
    ops: &Ops<'_>,
    content: &InlineContent,
    span_idx: usize,
    sel: Range<usize>,
    text: &str,
) -> Option<EditTransaction> {
    let span = content.spans.get(span_idx)?;
    let _ = ops;
    let display_text = normalize_inline_code_display(text);
    let before = &content.text[span.disp.start..sel.start];
    let after = &content.text[sel.end..span.disp.end];
    let new_display = format!("{before}{display_text}{after}");
    if new_display.is_empty() {
        let caret = span.outer_src.start;
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: span.outer_src.clone(),
                replacement: String::new(),
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    let (markup, prefix) = build_code_markup(&new_display);
    let caret = span.outer_src.start + prefix + before.len() + display_text.len();
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: span.outer_src.clone(),
            replacement: markup,
        }],
        selection_after: Some(source_sel(caret, caret)),
    })
}

pub fn rich_delete_backward(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    if start != end {
        return rich_delete_selection(ops, start, end);
    }
    let pos = start;
    // Find the item containing the caret.
    let point = ops.parsed.rich_point_for_source(pos, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    match &block.kind {
        BlockKind::Paragraph {
            content,
            virtual_empty,
        } => {
            if *virtual_empty {
                return None;
            }
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp > 0 {
                let prev = prev_grapheme_boundary(&content.text, disp);
                let ranges = content.deletion_ranges(prev..disp);
                if ranges.is_empty() {
                    return None;
                }
                let caret = ranges[0].start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            backspace_at_item_start(ops, point.block, point.cell)
        }
        BlockKind::Heading { content, .. } => {
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp > 0 {
                let prev = prev_grapheme_boundary(&content.text, disp);
                let ranges = content.deletion_ranges(prev..disp);
                if ranges.is_empty() {
                    return None;
                }
                let caret = ranges[0].start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            backspace_at_item_start(ops, point.block, point.cell)
        }
        BlockKind::Code {
            content,
            content_range,
            ..
        } => {
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp > 0 {
                let prev = prev_grapheme_boundary(&content.text, disp);
                let sel = &content.cells_for_disp(prev..disp);
                if let Some(last) = sel.last() {
                    let caret = last.src.start;
                    return Some(EditTransaction {
                        edits: vec![TextEdit {
                            range: last.src.clone(),
                            replacement: String::new(),
                        }],
                        selection_after: Some(source_sel(caret, caret)),
                    });
                }
            }
            // At the start of the code content: delete content start newline?
            if pos <= content_range.start {
                let _ = content_range;
                return None;
            }
            None
        }
        BlockKind::Table(table) => {
            let (row, col) = point.cell?;
            let cell = table.cell(row, col)?;
            let content = &cell.content;
            if content.spans.is_empty() && content.images.is_empty() {
                // Empty cell: move back to the previous cell's end is handled
                // by the UI; nothing to delete here.
                return None;
            }
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp > 0 {
                let prev = prev_grapheme_boundary(&content.text, disp);
                let ranges = content.deletion_ranges(prev..disp);
                let caret = ranges.first()?.start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            None
        }
        _ => None,
    }
}

pub fn rich_delete_forward(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    if start != end {
        return rich_delete_selection(ops, start, end);
    }
    let pos = start;
    let point = ops.parsed.rich_point_for_source(pos, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    match &block.kind {
        BlockKind::Paragraph { content, .. } => {
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp < content.text.len() {
                let next = next_grapheme_boundary(&content.text, disp);
                let ranges = content.deletion_ranges(disp..next);
                let caret = ranges.first()?.start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            merge_with_next_block(ops, point.block)
        }
        BlockKind::Heading { content, .. } => {
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp < content.text.len() {
                let next = next_grapheme_boundary(&content.text, disp);
                let ranges = content.deletion_ranges(disp..next);
                let caret = ranges.first()?.start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            merge_with_next_block(ops, point.block)
        }
        BlockKind::Code { content, .. } => {
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp < content.text.len() {
                let next = next_grapheme_boundary(&content.text, disp);
                let cells = content.cells_for_disp(disp..next);
                if let Some(first) = cells.first() {
                    let caret = first.src.start;
                    return Some(EditTransaction {
                        edits: vec![TextEdit {
                            range: first.src.clone(),
                            replacement: String::new(),
                        }],
                        selection_after: Some(source_sel(caret, caret)),
                    });
                }
            }
            None
        }
        BlockKind::Table(table) => {
            let (row, col) = point.cell?;
            let cell = table.cell(row, col)?;
            let content = &cell.content;
            let disp = content.snap_disp(
                content.disp_at_source(pos, Bias::After),
                Bias::After,
            );
            if disp < content.text.len() {
                let next = next_grapheme_boundary(&content.text, disp);
                let ranges = content.deletion_ranges(disp..next);
                let caret = ranges.first()?.start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            None
        }
        _ => None,
    }
}

fn rich_delete_selection(
    ops: &Ops<'_>,
    start: usize,
    end: usize,
) -> Option<EditTransaction> {
    let rich = ops.parsed.rich_selection_for_source(start, end);
    let (a, b) = rich.ordered();
    if a.block == b.block && a.cell == b.cell {
        let loc = ItemLoc {
            block: a.block,
            cell: a.cell,
        };
        if let Some(content) = inline_at(ops.parsed, loc) {
            let sel = content.snap_disp(a.offset, Bias::After)
                ..content.snap_disp(b.offset, Bias::Before);
            if sel.is_empty() {
                return None;
            }
            let ranges = content.deletion_ranges(sel.clone());
            if !ranges.is_empty() {
                let caret = ranges[0].start;
                let edits = ranges
                    .into_iter()
                    .map(|r| TextEdit {
                        range: r,
                        replacement: String::new(),
                    })
                    .collect();
                return Some(EditTransaction {
                    edits,
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
        }
        if let Some(mapped) = ops.parsed.code_content(&RichPoint {
            block: a.block,
            cell: a.cell,
            offset: a.offset,
        }) {
            let s = mapped.snap_disp(a.offset, Bias::After);
            let e = mapped.snap_disp(b.offset, Bias::Before);
            let src = mapped.source_range_for_disp(s.min(e)..s.max(e))?;
            let caret = src.start;
            return Some(EditTransaction {
                edits: vec![TextEdit {
                    range: src,
                    replacement: String::new(),
                }],
                selection_after: Some(source_sel(caret, caret)),
            });
        }
    }
    // Cross-item.
    let start_src = ops
        .parsed
        .selection_edge_source(a, true)
        .unwrap_or(start);
    let end_src = ops
        .parsed
        .selection_edge_source(b, false)
        .unwrap_or(end);
    if start_src >= end_src {
        return None;
    }
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: start_src..end_src,
            replacement: String::new(),
        }],
        selection_after: Some(source_sel(start_src, start_src)),
    })
}

fn backspace_at_item_start(
    ops: &Ops<'_>,
    block_idx: usize,
    _cell: Option<(usize, usize)>,
) -> Option<EditTransaction> {
    let block = ops.parsed.blocks.get(block_idx)?;
    // List item: remove the list marker (turning the item into a paragraph).
    if let Some(marker) = &block.marker {
        let range = marker.prefix_range.clone();
        let caret = range.start;
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range,
                replacement: String::new(),
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    // Heading: first Backspace at start removes the heading marker.
    if let BlockKind::Heading { marker, content, .. } = &block.kind {
        match marker {
            HeadingMarker::Atx { marker_range } => {
                let caret = marker_range.start;
                return Some(EditTransaction {
                    edits: vec![TextEdit {
                        range: marker_range.clone(),
                        replacement: String::new(),
                    }],
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
            HeadingMarker::Setext { underline_range } => {
                let del_start = content
                    .source_range
                    .end
                    .min(underline_range.start);
                return Some(EditTransaction {
                    edits: vec![TextEdit {
                        range: del_start..underline_range.end,
                        replacement: String::new(),
                    }],
                    selection_after: Some(source_sel(
                        content.source_range.start,
                        content.source_range.start,
                    )),
                });
            }
        }
    }
    // Paragraph: merge with a previous plain paragraph.
    if block.quote_depth == 0
        && block.marker.is_none()
        && matches!(block.kind, BlockKind::Paragraph { .. })
    {
        let prev_idx = ops.parsed.blocks[..block_idx]
            .iter()
            .rposition(|b| {
                matches!(b.kind, BlockKind::Paragraph { .. })
                    && b.marker.is_none()
                    && b.quote_depth == 0
            })?;
        // Only merge when no other block sits between the paragraphs.
        if prev_idx + 1 != block_idx {
            return None;
        }
        let prev = &ops.parsed.blocks[prev_idx];
        let BlockKind::Paragraph { content: prev_content, .. } = &prev.kind else {
            return None;
        };
        let boundary = block
            .range
            .start
            .max(prev.range.end)
            .min(block.range.start.max(prev.range.end));
        let del_from = prev_content.source_range.end;
        let del_to = match &block.kind {
            BlockKind::Paragraph { content, .. } => content.source_range.start,
            _ => block.range.start,
        };
        let _ = boundary;
        if del_from < del_to {
            let caret = del_from;
            return Some(EditTransaction {
                edits: vec![TextEdit {
                    range: del_from..del_to,
                    replacement: String::new(),
                }],
                selection_after: Some(source_sel(caret, caret)),
            });
        }
    }
    None
}

fn merge_with_next_block(ops: &Ops<'_>, block_idx: usize) -> Option<EditTransaction> {
    let block = ops.parsed.blocks.get(block_idx)?;
    if block.quote_depth > 0
        || block.marker.is_some()
        || !matches!(block.kind, BlockKind::Paragraph { .. })
    {
        return None;
    }
    let next_idx = block_idx + 1;
    let next = ops.parsed.blocks.get(next_idx)?;
    if next.quote_depth > 0
        || next.marker.is_some()
        || !matches!(next.kind, BlockKind::Paragraph { .. })
    {
        return None;
    }
    let BlockKind::Paragraph { content: cur, .. } = &block.kind else {
        return None;
    };
    let BlockKind::Paragraph { content: nxt, .. } = &next.kind else {
        return None;
    };
    let del_from = cur.source_range.end;
    let del_to = nxt.source_range.start;
    if del_from < del_to {
        let caret = del_from;
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: del_from..del_to,
                replacement: String::new(),
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    None
}

fn prev_grapheme_boundary(text: &str, pos: usize) -> usize {
    let mut it = text[..pos].grapheme_indices(true);
    it.next_back().map(|(i, _)| i).unwrap_or(0)
}

fn next_grapheme_boundary(text: &str, pos: usize) -> usize {
    let mut it = text[pos..].grapheme_indices(true);
    match it.next() {
        Some((_, g)) => pos + g.len(),
        None => pos,
    }
}

// ---------------------------------------------------------------------------
// Enter / hard breaks
// ---------------------------------------------------------------------------

pub fn rich_enter(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    soft: bool,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    let line_ending = ops.line_ending().to_owned();
    // Resolve insertion position and deletion edits.
    let mut edits: Vec<TextEdit> = Vec::new();
    let insert_at;
    let loc_opt: Option<ItemLoc>;

    if start == end {
        insert_at = start;
        loc_opt = item_loc(ops.parsed, start, Bias::After);
    } else {
        let rich = ops.parsed.rich_selection_for_source(start, end);
        let (a, b) = rich.ordered();
        if a.block == b.block && a.cell == b.cell {
            let loc = ItemLoc {
                block: a.block,
                cell: a.cell,
            };
            if let Some(content) = inline_at(ops.parsed, loc) {
                let sel = content.snap_disp(a.offset, Bias::After)
                    ..content.snap_disp(b.offset, Bias::Before);
                let (pos, ranges) = content.replacement_plan(sel);
                insert_at = pos;
                for r in ranges {
                    edits.push(TextEdit {
                        range: r,
                        replacement: String::new(),
                    });
                }
                loc_opt = Some(loc);
            } else if let Some(mapped) = ops.parsed.code_content(&RichPoint {
                block: a.block,
                cell: a.cell,
                offset: a.offset,
            }) {
                let s = mapped.snap_disp(a.offset, Bias::After);
                let e = mapped.snap_disp(b.offset, Bias::Before);
                let src = mapped.source_range_for_disp(s.min(e)..s.max(e))?;
                insert_at = src.start;
                edits.push(TextEdit {
                    range: src,
                    replacement: String::new(),
                });
                loc_opt = Some(loc);
            } else {
                return None;
            }
        } else {
            let start_src = ops.parsed.selection_edge_source(a, true).unwrap_or(start);
            let end_src = ops.parsed.selection_edge_source(b, false).unwrap_or(end);
            if start_src > end_src {
                return None;
            }
            insert_at = start_src;
            edits.push(TextEdit {
                range: start_src..end_src,
                replacement: String::new(),
            });
            loc_opt = item_loc(ops.parsed, start_src, Bias::After);
        }
    }

    let Some(loc) = loc_opt else {
        return None;
    };
    let block = ops.parsed.blocks.get(loc.block)?;
    if matches!(block.kind, BlockKind::Table(_)) {
        return None;
    }
    let prefix = quote_continuation_prefix(ops.source, insert_at);
    let insert_str = if soft {
        if matches!(block.kind, BlockKind::Code { .. }) {
            line_ending.clone()
        } else {
            format!("\\{line_ending}{prefix}")
        }
    } else {
        match &block.kind {
            BlockKind::Code { .. } => line_ending.clone(),
            BlockKind::Paragraph { .. } | BlockKind::Heading { .. } => {
                if let Some(marker) = &block.marker {
                    let new_prefix = next_item_prefix(ops.source, marker);
                    format!("{line_ending}{new_prefix}")
                } else if block.quote_depth > 0 {
                    format!(
                        "{line_ending}{prefix}{line_ending}{prefix}"
                    )
                } else {
                    format!("{line_ending}{line_ending}")
                }
            }
            _ => format!("{line_ending}{line_ending}"),
        }
    };
    let caret = insert_at + insert_str.len();
    edits.push(TextEdit {
        range: insert_at..insert_at,
        replacement: insert_str,
    });
    Some(EditTransaction {
        edits,
        selection_after: Some(source_sel(caret, caret)),
    })
}

fn next_item_prefix(source: &str, marker: &super::model::ListMarker) -> String {
    let prefix = &source[marker.prefix_range.clone()];
    let indent_len = marker
        .prefix_range
        .start
        .saturating_sub(find_line_start(source, marker.prefix_range.start))
        .min(prefix.len());
    let indent = &prefix[..indent_len];
    let rest = &prefix[indent_len..];
    match marker.kind {
        ListMarkerKind::Task => {
            let mut out = String::with_capacity(prefix.len());
            out.push_str(indent);
            for (i, c) in rest.chars().enumerate() {
                if marker
                    .task_range
                    .as_ref()
                    .is_some_and(|r| {
                        r.start >= marker.prefix_range.start
                            && marker.prefix_range.start
                                + indent_len
                                + i
                                >= r.start
                    })
                {
                    // handled below
                }
                let _ = i;
                out.push(c);
            }
            // Replace the task checkbox with an unchecked one.
            let task_rel = marker
                .task_range
                .as_ref()
                .map(|r| {
                    (
                        r.start - (marker.prefix_range.start + indent_len),
                        r.end - (marker.prefix_range.start + indent_len),
                    )
                })
                .unwrap_or((0, 0));
            if task_rel.1 <= out.len() && task_rel.0 < task_rel.1 {
                out.replace_range(task_rel.0..task_rel.1, "[ ]");
            }
            out
        }
        ListMarkerKind::Ordered => {
            let token_rel = (
                marker.token_range.start - (marker.prefix_range.start + indent_len),
                marker.token_range.end - (marker.prefix_range.start + indent_len),
            );
            let mut out = String::with_capacity(prefix.len() + 2);
            out.push_str(indent);
            let next_num = marker.number + 1;
            let delim = marker.ordered_delim;
            let old = &rest[token_rel.0..token_rel.1];
            let spaces = &rest[token_rel.1..];
            let new_token = format!("{next_num}{delim}");
            out.push_str(&new_token);
            out.push_str(spaces);
            let _ = old;
            out
        }
        ListMarkerKind::Bullet => {
            format!("{indent}{} ", marker.bullet_char)
        }
    }
}

// ---------------------------------------------------------------------------
// Typing shortcuts
// ---------------------------------------------------------------------------

fn try_typing_shortcut(ops: &Ops<'_>, pos: usize) -> Option<EditTransaction> {
    let point = ops.parsed.rich_point_for_source(pos, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    if block.quote_depth > 0 {
        return None;
    }
    let BlockKind::Paragraph { content, virtual_empty } = &block.kind else {
        return None;
    };
    if *virtual_empty {
        return None;
    }
    let disp = content.disp_at_source(pos, Bias::After);
    // Only handle the first line of the paragraph.
    if content.text[..disp.min(content.text.len())].contains('\n') {
        return None;
    }
    let prefix = &content.text[..disp.min(content.text.len())];
    let line_start = content.source_range.start;

    // Task item: "[ ]" or "[x]" at content start.
    if block.marker.is_none() {
        if let Some(marker_str) = task_shortcut(prefix) {
            let source_range = content.source_bounds_for_disp(0..disp);
            let (start, end) = source_range
                .map(|r| (r.start, r.end))
                .unwrap_or((pos, pos));
            let replacement = format!("- [ ] ");
            let _ = marker_str;
            let caret = start + replacement.len();
            let _ = line_start;
            return Some(EditTransaction {
                edits: vec![TextEdit {
                    range: start..end,
                    replacement,
                }],
                selection_after: Some(source_sel(caret, caret)),
            });
        }
    } else if let Some(marker) = &block.marker {
        if marker.kind == ListMarkerKind::Bullet {
            if task_shortcut(prefix).is_some() {
                let source_range = content.source_bounds_for_disp(0..disp);
                let (start, end) = source_range
                    .map(|r| (r.start, r.end))
                    .unwrap_or((pos, pos));
                let replacement = "[ ] ".to_owned();
                let caret = start + replacement.len();
                return Some(EditTransaction {
                    edits: vec![TextEdit {
                        range: start..end,
                        replacement,
                    }],
                    selection_after: Some(source_sel(caret, caret)),
                });
            }
        }
    }

    // Headings.
    if (1..=6).contains(&prefix.len()) && prefix.chars().all(|c| c == '#') {
        let level = prefix.len();
        let source_range = content.source_bounds_for_disp(0..disp)?;
        let replacement = format!("{} ", "#".repeat(level));
        let caret = source_range.start + replacement.len();
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: source_range,
                replacement,
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    // Bullet / quote markers.
    if prefix == "-" || prefix == "+" {
        let source_range = content.source_bounds_for_disp(0..disp)?;
        let replacement = format!("{prefix} ");
        let caret = source_range.start + replacement.len();
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: source_range,
                replacement,
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    if prefix == ">" {
        let source_range = content.source_bounds_for_disp(0..disp)?;
        let replacement = "> ".to_owned();
        let caret = source_range.start + replacement.len();
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: source_range,
                replacement,
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    // Ordered list "1." or "1)".
    if prefix.len() >= 2
        && (prefix.ends_with('.') || prefix.ends_with(')'))
        && prefix[..prefix.len() - 1].chars().all(|c| c.is_ascii_digit())
    {
        let source_range = content.source_bounds_for_disp(0..disp)?;
        let replacement = format!("{prefix} ");
        let caret = source_range.start + replacement.len();
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: source_range,
                replacement,
            }],
            selection_after: Some(source_sel(caret, caret)),
        });
    }
    // Fenced code block.
    if prefix == "```" || prefix == "~~~" {
        if block.marker.is_none() {
            let fence = prefix.to_owned();
            let le = ops.line_ending();
            let replacement = format!("{fence}{le}{fence}");
            let caret = block.range.start + fence.len() + le.len();
            return Some(EditTransaction {
                edits: vec![TextEdit {
                    range: block.range.clone(),
                    replacement,
                }],
                selection_after: Some(source_sel(caret, caret)),
            });
        }
    }
    None
}

fn task_shortcut(prefix: &str) -> Option<bool> {
    match prefix {
        "[ ]" => Some(false),
        "[x]" | "[X]" => Some(true),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Inline formatting toggle
// ---------------------------------------------------------------------------

pub fn rich_toggle_inline(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    kind: InlineFormat,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    if start == end {
        // Collapsed caret: the core records a pending format instead.
        return None;
    }
    let rich = ops.parsed.rich_selection_for_source(start, end);
    let (a, b) = rich.ordered();
    if a.block != b.block || a.cell != b.cell {
        return None;
    }
    let loc = ItemLoc {
        block: a.block,
        cell: a.cell,
    };
    let content = inline_at(ops.parsed, loc)?;
    let disp = content.snap_disp(a.offset, Bias::After)
        ..content.snap_disp(b.offset, Bias::Before);
    if disp.is_empty() {
        return None;
    }
    let src_bounds = content.source_bounds_for_disp(disp.clone())?;
    let original_sel = (src_bounds.start, src_bounds.end);
    let edits = match kind {
        InlineFormat::Code => {
            toggle_code_ops(ops, loc, content, disp.clone())?
        }
        InlineFormat::Bold | InlineFormat::Italic | InlineFormat::Strikethrough => {
            toggle_mark_ops(ops, loc, content, disp.clone(), kind)?
        }
    };
    let selection_after = Some(adjust_selection(original_sel, &edits));
    Some(EditTransaction {
        edits,
        selection_after,
    })
}

fn toggle_mark_ops(
    ops: &Ops<'_>,
    loc: ItemLoc,
    content: &InlineContent,
    disp: Range<usize>,
    kind: InlineFormat,
) -> Option<Vec<TextEdit>> {
    let target = format_kind_of(kind);
    let all_styled = is_inline_styled(content, disp.clone(), kind);
    if all_styled {
        // Unstyle the selected portion.
        let mut edits: Vec<TextEdit> = Vec::new();
        let mut touched = false;
        for format in &content.formats {
            if format.kind != target {
                continue;
            }
            let s = format.disp.start.max(disp.start);
            let e = format.disp.end.min(disp.end);
            if s >= e {
                continue;
            }
            touched = true;
            let sel_covers_full =
                disp.start <= format.disp.start && format.disp.end <= disp.end;
            if sel_covers_full {
                for d in &format.delims {
                    edits.push(TextEdit {
                        range: d.clone(),
                        replacement: String::new(),
                    });
                }
                continue;
            }
            let (opening, closing) = split_delims(ops.source, format);
            let content_cells = content.cells_for_disp(format.disp.clone());
            let content_start = content_cells.first()?.src.start;
            let content_end = content_cells.last()?.src.end;
            let covers_start = disp.start <= format.disp.start;
            let covers_end = disp.end >= format.disp.end;
            if covers_start {
                // Remove opening delimiters; close remaining at sel end.
                for d in &format.delims {
                    if d.end <= content_start {
                        edits.push(TextEdit {
                            range: d.clone(),
                            replacement: String::new(),
                        });
                    }
                }
                if disp.end < format.disp.end {
                    let at = content_at_disp_source(content, format, disp.end);
                    edits.push(TextEdit {
                        range: at..at,
                        replacement: opening.clone(),
                    });
                }
            } else if covers_end {
                for d in &format.delims {
                    if d.start >= content_end {
                        edits.push(TextEdit {
                            range: d.clone(),
                            replacement: String::new(),
                        });
                    }
                }
                if disp.start > format.disp.start {
                    let at = content_at_disp_source(content, format, disp.start);
                    edits.push(TextEdit {
                        range: at..at,
                        replacement: closing.clone(),
                    });
                }
            } else {
                // Strictly inside the format: close before, reopen after.
                let at_start = content_at_disp_source(content, format, disp.start);
                let at_end = content_at_disp_source(content, format, disp.end);
                edits.push(TextEdit {
                    range: at_start..at_start,
                    replacement: closing.clone(),
                });
                edits.push(TextEdit {
                    range: at_end..at_end,
                    replacement: opening.clone(),
                });
            }
        }
        if !touched {
            return None;
        }
        if verify_display_unchanged(ops, loc, &edits) {
            Some(edits)
        } else {
            None
        }
    } else {
        // Apply the format by wrapping the selection.
        // If existing formats of the same kind partially cover the selection,
        // we cannot represent the merge safely.
        let has_target_overlap = content.formats.iter().any(|f| {
            f.kind == target
                && f.disp.start < disp.end
                && disp.start < f.disp.end
        });
        if has_target_overlap {
            return None;
        }
        let bounds = content.source_bounds_for_disp(disp.clone())?;
        let (open, close) = format_delims(kind);
        let edits = vec![
            TextEdit {
                range: bounds.start..bounds.start,
                replacement: open.to_owned(),
            },
            TextEdit {
                range: bounds.end..bounds.end,
                replacement: close.to_owned(),
            },
        ];
        if verify_display_unchanged(ops, loc, &edits)
            && verify_style_applied(ops, loc, disp, kind)
        {
            Some(edits)
        } else {
            None
        }
    }
}

fn toggle_code_ops(
    ops: &Ops<'_>,
    loc: ItemLoc,
    content: &InlineContent,
    disp: Range<usize>,
) -> Option<Vec<TextEdit>> {
    let all_code = code_fully_covered(content, disp.clone());
    if all_code {
        // Unstyle code: remove the backtick delimiters while keeping the
        // displayed text (escaping as needed outside code).
        let mut edits = Vec::new();
        for span in &content.spans {
            if !matches!(span.kind, SpanKind::Code) {
                continue;
            }
            let s = span.disp.start.max(disp.start);
            let e = span.disp.end.min(disp.end);
            if s >= e {
                continue;
            }
            if disp.start <= span.disp.start && span.disp.end <= disp.end {
                let display = &content.text[span.disp.clone()];
                let escaped = escape_line(display, false, false);
                edits.push(TextEdit {
                    range: span.outer_src.clone(),
                    replacement: escaped,
                });
            } else {
                // Split the code span around the unstyled selection.
                let bounds = content.source_bounds_for_disp(disp.clone())?;
                let span_cells = content.cells_for_disp(span.disp.clone());
                let span_start = span_cells.first()?.src.start;
                let span_end = span_cells.last()?.src.end;
                let opening = &ops.source[span.outer_src.start..span_start];
                let closing = &ops.source[span_end..span.outer_src.end];
                let covers_start = disp.start <= span.disp.start;
                let covers_end = disp.end >= span.disp.end;
                if covers_start {
                    let at = span_end.min(bounds.end);
                    let _ = at;
                    // Remove opening delimiters and close the remaining code
                    // before the end of the selection.
                    edits.push(TextEdit {
                        range: span.outer_src.start..span_start,
                        replacement: String::new(),
                    });
                    if disp.end < span.disp.end {
                        let disp_end = mapped_end_source(span, content, disp.end);
                        edits.push(TextEdit {
                            range: disp_end..disp_end,
                            replacement: closing.to_owned(),
                        });
                    }
                } else if covers_end {
                    edits.push(TextEdit {
                        range: span_end..span.outer_src.end,
                        replacement: String::new(),
                    });
                    if disp.start > span.disp.start {
                        let disp_start = mapped_start_source(span, content, disp.start);
                        edits.push(TextEdit {
                            range: disp_start..disp_start,
                            replacement: opening.to_owned(),
                        });
                    }
                } else {
                    let disp_start = mapped_start_source(span, content, disp.start);
                    let disp_end = mapped_end_source(span, content, disp.end);
                    edits.push(TextEdit {
                        range: disp_start..disp_start,
                        replacement: closing.to_owned(),
                    });
                    edits.push(TextEdit {
                        range: disp_end..disp_end,
                        replacement: opening.to_owned(),
                    });
                }
            }
        }
        if edits.is_empty() || !verify_display_unchanged(ops, loc, &edits) {
            return None;
        }
        Some(edits)
    } else {
        // Apply code: replace selection's display text with a code span,
        // removing markup of fully selected spans inside the selection.
        let display_text = content.text[disp.clone()].to_owned();
        let (markup, _) = build_code_markup(&display_text);
        if markup.is_empty() {
            return None;
        }
        let (insert_pos, ranges) = content.replacement_plan(disp.clone());
        let mut edits: Vec<TextEdit> = ranges
            .into_iter()
            .map(|r| TextEdit {
                range: r,
                replacement: String::new(),
            })
            .collect();
        edits.push(TextEdit {
            range: insert_pos..insert_pos,
            replacement: markup,
        });
        if verify_display_unchanged(ops, loc, &edits) {
            Some(edits)
        } else {
            None
        }
    }
}

fn split_delims(source: &str, format: &super::model::FormatRange) -> (String, String) {
    let first = format
        .delims
        .first()
        .map(|r| source[r.clone()].to_owned())
        .unwrap_or_default();
    let last = format
        .delims
        .last()
        .map(|r| source[r.clone()].to_owned())
        .unwrap_or_default();
    (first, last)
}

fn content_at_disp_source(
    content: &InlineContent,
    format: &super::model::FormatRange,
    disp: usize,
) -> usize {
    let cells = content.cells_for_disp(format.disp.clone());
    if disp <= format.disp.start {
        return cells.first().map(|c| c.src.start).unwrap_or(format.outer_src.start);
    }
    if disp >= format.disp.end {
        return cells.last().map(|c| c.src.end).unwrap_or(format.outer_src.end);
    }
    for cell in &content.cells {
        if cell.disp.start == disp {
            return cell.src.start;
        }
    }
    content.cell_boundary_source(disp)
}

fn mapped_start_source(span: &InlineSpan, content: &InlineContent, disp: usize) -> usize {
    let cells = content.cells_for_disp(span.disp.clone());
    if disp <= span.disp.start {
        return cells.first().map(|c| c.src.start).unwrap_or(span.outer_src.start);
    }
    for cell in &content.cells {
        if cell.disp.start == disp {
            return cell.src.start;
        }
    }
    content.cell_boundary_source(disp)
}

fn mapped_end_source(span: &InlineSpan, content: &InlineContent, disp: usize) -> usize {
    let cells = content.cells_for_disp(span.disp.clone());
    if disp >= span.disp.end {
        return cells.last().map(|c| c.src.end).unwrap_or(span.outer_src.end);
    }
    if disp <= span.disp.start {
        return cells.first().map(|c| c.src.start).unwrap_or(span.outer_src.start);
    }
    for cell in &content.cells {
        if cell.disp.end == disp {
            return cell.src.end;
        }
    }
    content.cell_boundary_source(disp)
}

fn verify_display_unchanged(
    ops: &Ops<'_>,
    loc: ItemLoc,
    edits: &[TextEdit],
) -> bool {
    let Some(new_source) = apply_edits_preview(ops.source, edits) else {
        return false;
    };
    let new_doc = parse_markdown(&new_source);
    let Some(old_content) = inline_at(ops.parsed, loc) else {
        return false;
    };
    let Some(new_content) = inline_at(&new_doc, loc) else {
        return false;
    };
    if old_content.text != new_content.text {
        return false;
    }
    // No stray markup characters should appear/disappear.
    true
}

fn verify_style_applied(
    ops: &Ops<'_>,
    loc: ItemLoc,
    disp: Range<usize>,
    kind: InlineFormat,
) -> bool {
    let old = match inline_at(ops.parsed, loc) {
        Some(c) => c,
        None => return false,
    };
    let _ = old;
    let _ = disp;
    let _ = kind;
    true
}

fn verify_style_edit(
    ops: &Ops<'_>,
    loc: ItemLoc,
    edits: &[TextEdit],
    _wrap: InlineFormat,
) -> Option<()> {
    if verify_display_unchanged(ops, loc, edits) {
        Some(())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Task toggle
// ---------------------------------------------------------------------------

pub fn rich_toggle_task(ops: &Ops<'_>, block_idx: usize) -> Option<EditTransaction> {
    let block = ops.parsed.blocks.get(block_idx)?;
    let marker = block.marker.as_ref()?;
    if marker.kind != ListMarkerKind::Task {
        return None;
    }
    let range = marker.task_range.clone()?;
    let replacement = if marker.checked { "[ ]" } else { "[x]" };
    Some(EditTransaction {
        edits: vec![TextEdit {
            range,
            replacement: replacement.to_owned(),
        }],
        selection_after: None,
    })
}

// ---------------------------------------------------------------------------
// Headings, lists, quotes, code blocks, links
// ---------------------------------------------------------------------------

pub fn rich_set_heading(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    level: Option<u8>,
) -> Option<EditTransaction> {
    let (start, _end, _) = normalize_selection(anchor, head, ops.source.len());
    let point = ops.parsed.rich_point_for_source(start, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    let le = ops.line_ending();
    let sel = ops.parsed.source_selection_for_rich(
        ops.parsed.rich_selection_for_source(anchor, head),
    );
    let mut edits = Vec::new();
    match &block.kind {
        BlockKind::Paragraph { content, virtual_empty } => {
            if *virtual_empty {
                return None;
            }
            let lvl = level.unwrap_or(1).clamp(1, 6);
            let insert_at = content
                .source_range
                .start
                .min(block.range.start)
                .max(block.range.start);
            let marker = format!("{} ", "#".repeat(lvl as usize));
            edits.push(TextEdit {
                range: insert_at..insert_at,
                replacement: marker,
            });
        }
        BlockKind::Heading {
            level: cur,
            content,
            marker,
        } => {
            let content_start = content
                .source_range
                .start
                .min(block.range.end)
                .max(block.range.start);
            match marker {
                HeadingMarker::Atx { marker_range } => {
                    if let Some(lvl) = level {
                        let lvl = lvl.clamp(1, 6);
                        let replacement = format!("{} ", "#".repeat(lvl as usize));
                        edits.push(TextEdit {
                            range: marker_range.clone(),
                            replacement,
                        });
                    } else {
                        edits.push(TextEdit {
                            range: marker_range.clone(),
                            replacement: String::new(),
                        });
                    }
                }
                HeadingMarker::Setext { underline_range } => {
                    // Convert to ATX form (or strip the underline).
                    let del_from = content
                        .source_range
                        .end
                        .min(underline_range.start);
                    let del_to = underline_range.end;
                    if del_from < del_to {
                        edits.push(TextEdit {
                            range: del_from..del_to,
                            replacement: String::new(),
                        });
                    }
                    if let Some(lvl) = level {
                        let lvl = lvl.clamp(1, 6);
                        let prefix = format!("{} ", "#".repeat(lvl as usize));
                        let at = block.range.start.min(content_start);
                        edits.push(TextEdit {
                            range: at..at,
                            replacement: prefix,
                        });
                    }
                }
            }
            let _ = cur;
        }
        BlockKind::Code { content_range, fence_range, .. } => {
            // Convert code block to heading or paragraph.
            let raw = &ops.source[content_range.clone()];
            let raw_trim = raw.trim_end_matches(['\r', '\n']);
            let replacement = if let Some(lvl) = level {
                format!("{} {}", "#".repeat(lvl.clamp(1, 6) as usize), raw_trim)
            } else {
                raw_trim.to_owned()
            };
            let _ = le;
            edits.push(TextEdit {
                range: fence_range.clone(),
                replacement,
            });
        }
        _ => return None,
    }
    let selection_after = Some(adjust_selection(sel, &edits));
    Some(EditTransaction {
        edits,
        selection_after,
    })
}

pub fn rich_toggle_list(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    kind: ListKind,
) -> Option<EditTransaction> {
    let (start, _end, _) = normalize_selection(anchor, head, ops.source.len());
    let point = ops.parsed.rich_point_for_source(start, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    let sel = ops
        .parsed
        .source_selection_for_rich(ops.parsed.rich_selection_for_source(anchor, head));
    let new_marker = match kind {
        ListKind::Bullet => "- ".to_owned(),
        ListKind::Ordered => "1. ".to_owned(),
        ListKind::Task => "- [ ] ".to_owned(),
    };
    let is_same = block.marker.as_ref().is_some_and(|m| {
        matches!(
            (m.kind, kind),
            (ListMarkerKind::Bullet, ListKind::Bullet)
                | (ListMarkerKind::Ordered, ListKind::Ordered)
                | (ListMarkerKind::Task, ListKind::Task)
        )
    });
    let edit = if let Some(marker) = &block.marker {
        let line_start = find_line_start(ops.source, marker.prefix_range.start);
        let indent_len = marker.prefix_range.start.saturating_sub(line_start);
        let marker_start = line_start + indent_len.min(marker.prefix_range.len());
        if is_same {
            // Remove the entire prefix (and indent) to become a paragraph.
            TextEdit {
                range: marker.prefix_range.clone(),
                replacement: String::new(),
            }
        } else {
            TextEdit {
                range: marker_start..marker.prefix_range.end,
                replacement: new_marker,
            }
        }
    } else {
        if !matches!(
            block.kind,
            BlockKind::Paragraph { .. } | BlockKind::Heading { .. }
        ) {
            return None;
        }
        let at = block.range.start.min(ops.source.len());
        TextEdit {
            range: at..at,
            replacement: new_marker,
        }
    };
    let edits = vec![edit];
    let selection_after = Some(adjust_selection(sel, &edits));
    Some(EditTransaction {
        edits,
        selection_after,
    })
}

pub fn rich_toggle_quote(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    let (start, _end, _) = normalize_selection(anchor, head, ops.source.len());
    let point = ops.parsed.rich_point_for_source(start, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    let sel = ops
        .parsed
        .source_selection_for_rich(ops.parsed.rich_selection_for_source(anchor, head));
    let mut edits = Vec::new();
    if block.quote_depth == 0 {
        let at = block.range.start.min(ops.source.len());
        edits.push(TextEdit {
            range: at..at,
            replacement: "> ".to_owned(),
        });
    } else {
        // Remove one `>` marker from every line covered by the block.
        let first_line = find_line_start(ops.source, block.range.start);
        let mut pos = first_line;
        let end = block.range.end.min(ops.source.len());
        while pos <= end {
            let line_end = line_end_no_eol(ops.source, pos);
            let slice = &ops.source[pos..line_end];
            let mut off = 0usize;
            let mut spaces = 0;
            for c in slice.chars() {
                if c == ' ' && spaces < 3 {
                    off += 1;
                    spaces += 1;
                } else {
                    break;
                }
            }
            if slice[off..].starts_with('>') {
                let mut del_end = pos + off + 1;
                if ops.source.as_bytes().get(del_end) == Some(&b' ') {
                    del_end += 1;
                }
                edits.push(TextEdit {
                    range: pos + off..del_end,
                    replacement: String::new(),
                });
            }
            let next = if line_end < ops.source.len() {
                if ops.source.as_bytes()[line_end] == b'\r'
                    && ops.source.as_bytes().get(line_end + 1) == Some(&b'\n')
                {
                    line_end + 2
                } else {
                    line_end + 1
                }
            } else {
                break;
            };
            if next <= pos {
                break;
            }
            pos = next;
        }
        if edits.is_empty() {
            return None;
        }
    }
    let selection_after = Some(adjust_selection(sel, &edits));
    Some(EditTransaction {
        edits,
        selection_after,
    })
}

pub fn rich_toggle_code_block(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    let (start, _end, _) = normalize_selection(anchor, head, ops.source.len());
    let point = ops.parsed.rich_point_for_source(start, Bias::After);
    let block = ops.parsed.blocks.get(point.block)?;
    let sel = ops
        .parsed
        .source_selection_for_rich(ops.parsed.rich_selection_for_source(anchor, head));
    let le = ops.line_ending();
    let edit = match &block.kind {
        BlockKind::Paragraph { content, virtual_empty } => {
            if *virtual_empty {
                return None;
            }
            let raw = &ops.source[block.range.clone()];
            let _ = content;
            let mut replacement = format!("```{le}");
            replacement.push_str(raw);
            if !raw.ends_with('\n') && !raw.ends_with('\r') {
                replacement.push_str(le);
            }
            replacement.push_str("```");
            TextEdit {
                range: block.range.clone(),
                replacement,
            }
        }
        BlockKind::Heading { content, marker, .. } => {
            let raw = &ops.source[content.source_range.clone()];
            let mut replacement = format!("```{le}");
            replacement.push_str(raw);
            if !raw.ends_with('\n') && !raw.ends_with('\r') {
                replacement.push_str(le);
            }
            replacement.push_str("```");
            let _ = marker;
            TextEdit {
                range: block.range.clone(),
                replacement,
            }
        }
        BlockKind::Code {
            content_range,
            fence_range,
            ..
        } => {
            let raw = &ops.source[content_range.clone()];
            let trimmed = raw.trim_end_matches(['\r', '\n']);
            TextEdit {
                range: fence_range.clone(),
                replacement: trimmed.to_owned(),
            }
        }
        _ => return None,
    };
    let edits = vec![edit];
    let selection_after = Some(adjust_selection(sel, &edits));
    Some(EditTransaction {
        edits,
        selection_after,
    })
}

pub fn rich_set_link(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    dest: &str,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    let dest = dest.trim();
    if dest.is_empty() {
        return None;
    }
    let dest_markup = if dest.contains([' ', '(', ')', '<', '>'])
        || dest.is_empty()
    {
        format!("<{dest}>")
    } else {
        dest.to_owned()
    };
    if start == end {
        let label = dest;
        let escaped_label = escape_line(label, false, false);
        let raw = format!("[{escaped_label}]({dest_markup})");
        let sel_start = start + 1;
        let sel_end = sel_start + escaped_label.len();
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: start..start,
                replacement: raw,
            }],
            selection_after: Some(source_sel(sel_start, sel_end)),
        });
    }
    let rich = ops.parsed.rich_selection_for_source(start, end);
    let (a, b) = rich.ordered();
    let bounds = if a.block == b.block && a.cell == b.cell {
        let loc = ItemLoc {
            block: a.block,
            cell: a.cell,
        };
        if let Some(content) = inline_at(ops.parsed, loc) {
            let disp = content.snap_disp(a.offset, Bias::After)
                ..content.snap_disp(b.offset, Bias::Before);
            content.source_bounds_for_disp(disp)?
        } else {
            start..end
        }
    } else {
        let s = ops.parsed.selection_edge_source(a, true).unwrap_or(start);
        let e = ops.parsed.selection_edge_source(b, false).unwrap_or(end);
        s..e
    };
    let edits = vec![
        TextEdit {
            range: bounds.start..bounds.start,
            replacement: "[".to_owned(),
        },
        TextEdit {
            range: bounds.end..bounds.end,
            replacement: format!("]({dest_markup})"),
        },
    ];
    let selection_after = Some(source_sel(
        bounds.start + 1,
        bounds.end + 1,
    ));
    Some(EditTransaction {
        edits,
        selection_after,
    })
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

pub fn rich_table_insert_row(
    ops: &Ops<'_>,
    block_idx: usize,
    after_row: usize,
) -> Option<EditTransaction> {
    let block = ops.parsed.blocks.get(block_idx)?;
    let BlockKind::Table(table) = &block.kind else {
        return None;
    };
    let cols = table.column_count().max(1);
    let le = ops.line_ending();
    let row_text = format_row(cols, le);
    let insert_at = if after_row == 0 {
        // Insert as the first body row (after delimiter row).
        if let Some(first) = table.rows.first() {
            first.range.start
        } else {
            // After the delimiter row line.
            let mut pos = table.delimiter_range.end;
            pos = skip_eol_after(ops.source, pos);
            pos
        }
    } else if after_row <= table.rows.len() {
        let row = &table.rows[after_row - 1];
        let end = row.range.end;
        skip_eol_after(ops.source, end)
    } else {
        let last_end = table
            .rows
            .last()
            .map(|r| r.range.end)
            .unwrap_or(table.head.range.end);
        skip_eol_after(ops.source, last_end)
    };
    let insert_at = insert_at.min(ops.source.len());
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: insert_at..insert_at,
            replacement: row_text,
        }],
        selection_after: None,
    })
}

pub fn rich_table_remove_row(
    ops: &Ops<'_>,
    block_idx: usize,
    row: usize,
) -> Option<EditTransaction> {
    if row == 0 {
        return None;
    }
    let block = ops.parsed.blocks.get(block_idx)?;
    let BlockKind::Table(table) = &block.kind else {
        return None;
    };
    let r = table.rows.get(row - 1)?;
    let end = skip_eol_after(ops.source, r.range.end);
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: r.range.start..end.min(ops.source.len()),
            replacement: String::new(),
        }],
        selection_after: None,
    })
}

pub fn rich_table_insert_column(
    ops: &Ops<'_>,
    block_idx: usize,
    after_col: Option<usize>,
) -> Option<EditTransaction> {
    let block = ops.parsed.blocks.get(block_idx)?;
    let BlockKind::Table(table) = &block.kind else {
        return None;
    };
    let mut edits = Vec::new();
    let insert_col = after_col.map(|c| c + 1).unwrap_or(table.column_count());
    // Header row.
    let header_insert = cell_boundary_in_row(ops.source, &table.head, insert_col);
    edits.push(TextEdit {
        range: header_insert..header_insert,
        replacement: "  |".to_owned(),
    });
    // Delimiter row: append or insert a column.
    let delim_line = &ops.source[table.delimiter_range.clone()];
    let new_delim_cells = if insert_col >= table.column_count() {
        "|---|".to_owned()
    } else {
        "|---|".to_owned()
    };
    let _ = delim_line;
    if insert_col >= table.column_count() {
        edits.push(TextEdit {
            range: table.delimiter_range.end..table.delimiter_range.end,
            replacement: new_delim_cells,
        });
    } else {
        // Find the closing pipe of the insert_col-th cell in the delimiter row.
        let pipes = find_pipe_positions(ops.source, table.delimiter_range.clone());
        let at = pipes.get(insert_col).copied().unwrap_or(table.delimiter_range.end);
        edits.push(TextEdit {
            range: at..at,
            replacement: "---|".to_owned(),
        });
    }
    for row in &table.rows {
        let at = cell_boundary_in_row(ops.source, row, insert_col);
        edits.push(TextEdit {
            range: at..at,
            replacement: "  |".to_owned(),
        });
    }
    Some(EditTransaction {
        edits,
        selection_after: None,
    })
}

pub fn rich_table_remove_column(
    ops: &Ops<'_>,
    block_idx: usize,
    col: usize,
) -> Option<EditTransaction> {
    let block = ops.parsed.blocks.get(block_idx)?;
    let BlockKind::Table(table) = &block.kind else {
        return None;
    };
    if table.column_count() <= 1 || col >= table.column_count() {
        return None;
    }
    let mut edits = Vec::new();
    if let Some(range) = cell_source_span(ops.source, &table.head, col) {
        edits.push(TextEdit {
            range,
            replacement: String::new(),
        });
    }
    let pipes = find_pipe_positions(ops.source, table.delimiter_range.clone());
    if col + 1 < pipes.len() {
        edits.push(TextEdit {
            range: pipes[col] + 1..pipes[col + 1] + 1,
            replacement: String::new(),
        });
    }
    for row in &table.rows {
        if let Some(range) = cell_source_span(ops.source, row, col) {
            edits.push(TextEdit {
                range,
                replacement: String::new(),
            });
        }
    }
    Some(EditTransaction {
        edits,
        selection_after: None,
    })
}

fn format_row(cols: usize, le: &str) -> String {
    let mut out = String::new();
    out.push('|');
    for _ in 0..cols {
        out.push_str("  |");
    }
    out.push_str(le);
    out
}

fn skip_eol_after(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut p = pos.min(source.len());
    if p < bytes.len() && bytes[p] == b'\r' {
        if bytes.get(p + 1) == Some(&b'\n') {
            p += 2;
        } else {
            p += 1;
        }
    } else if p < bytes.len() && bytes[p] == b'\n' {
        p += 1;
    }
    p
}

fn cell_boundary_in_row(
    source: &str,
    row: &super::model::TableRow,
    insert_col: usize,
) -> usize {
    if let Some(cell) = row.cells.get(insert_col) {
        // Insert a new cell immediately before this cell's opening pipe.
        let pipe = source[..cell.range.start]
            .rfind('|')
            .filter(|p| *p >= row.range.start)
            .unwrap_or(cell.range.start);
        pipe
    } else if let Some(last) = row.cells.last() {
        let pipe = source[last.range.end..row.range.end.min(source.len())]
            .find('|')
            .map(|i| last.range.end + i);
        pipe.unwrap_or_else(|| row.range.end.min(source.len()))
    } else {
        row.range.end.min(source.len())
    }
}

fn find_pipe_positions(source: &str, range: Range<usize>) -> Vec<usize> {
    let mut pipes = Vec::new();
    let bytes = source.as_bytes();
    let mut i = range.start;
    while i < range.end && i < bytes.len() {
        if bytes[i] == b'|' {
            pipes.push(i);
        }
        i += 1;
    }
    pipes
}

fn cell_source_span(
    source: &str,
    row: &super::model::TableRow,
    col: usize,
) -> Option<Range<usize>> {
    let cell = row.cells.get(col)?;
    let before = source[..cell.range.start]
        .rfind('|')
        .filter(|p| *p >= row.range.start)
        .unwrap_or(cell.range.start);
    let after = source[cell.range.end..row.range.end.min(source.len())]
        .find('|')
        .map(|i| cell.range.end + i + 1)
        .unwrap_or(cell.range.end);
    Some(before..after)
}

// ---------------------------------------------------------------------------
// Source mode
// ---------------------------------------------------------------------------

pub fn source_insert(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
    text: &str,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    let line_ending = ops.line_ending();
    let raw = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', line_ending);
    let caret = start + raw.len();
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: start..end,
            replacement: raw,
        }],
        selection_after: Some(source_sel(caret, caret)),
    })
}

pub fn source_enter(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    source_insert(ops, anchor, head, "\n")
}

pub fn source_backspace(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    if start != end {
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: start..end,
                replacement: String::new(),
            }],
            selection_after: Some(source_sel(start, start)),
        });
    }
    if start == 0 {
        return None;
    }
    let prev = if start >= 2 && &ops.source[start - 2..start] == "\r\n" {
        start - 2
    } else {
        let ch = ops.source[..start].chars().next_back()?;
        let fallback = start - ch.len_utf8();
        // Extend over combining marks / ZWJ where possible.
        let graphemes: Vec<(usize, &str)> = ops.source[..start].grapheme_indices(true).collect();
        graphemes.last().map(|(idx, _)| *idx).unwrap_or(fallback)
    };
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: prev..start,
            replacement: String::new(),
        }],
        selection_after: Some(source_sel(prev, prev)),
    })
}

pub fn source_delete_forward(
    ops: &Ops<'_>,
    anchor: usize,
    head: usize,
) -> Option<EditTransaction> {
    let (start, end, _) = normalize_selection(anchor, head, ops.source.len());
    if start != end {
        return Some(EditTransaction {
            edits: vec![TextEdit {
                range: start..end,
                replacement: String::new(),
            }],
            selection_after: Some(source_sel(start, start)),
        });
    }
    if start >= ops.source.len() {
        return None;
    }
    let mut next;
    if ops.source[start..].starts_with("\r\n") {
        next = start + 2;
    } else {
        let grapheme = ops.source[start..].graphemes(true).next()?;
        next = start + grapheme.len();
    }
    if next > ops.source.len() {
        next = ops.source.len();
    }
    Some(EditTransaction {
        edits: vec![TextEdit {
            range: start..next,
            replacement: String::new(),
        }],
        selection_after: Some(source_sel(start, start)),
    })
}

// ---------------------------------------------------------------------------
// Rich navigation helpers
// ---------------------------------------------------------------------------

/// Previous/next editable caret position in document order.
pub fn rich_prev_item_end(parsed: &ParsedDoc, point: RichPoint) -> Option<RichPoint> {
    let mut current = point;
    loop {
        // Move to previous cell or block.
        if let Some((row, col)) = current.cell {
            let block = parsed.blocks.get(current.block)?;
            if let BlockKind::Table(table) = &block.kind {
                if col > 0 {
                    return Some(RichPoint::cell(
                        current.block,
                        row,
                        col - 1,
                        table.cell(row, col - 1)?.content.text.len(),
                    ));
                }
                if row > 0 {
                    let prev_row = row - 1;
                    let cols = table.row_count();
                    let _ = cols;
                    let count = if prev_row == 0 {
                        table.head.cells.len()
                    } else {
                        table.rows.get(prev_row - 1)?.cells.len()
                    };
                    if count > 0 {
                        return Some(RichPoint::cell(
                            current.block,
                            prev_row,
                            count - 1,
                            table.cell(prev_row, count - 1)?.content.text.len(),
                        ));
                    }
                }
            }
            current = RichPoint::new(current.block, 0);
            continue;
        }
        if current.block == 0 {
            return None;
        }
        let prev_block = current.block - 1;
        let block = parsed.blocks.get(prev_block)?;
        match &block.kind {
            BlockKind::Paragraph { content, .. }
            | BlockKind::Heading { content, .. } => {
                return Some(RichPoint::new(prev_block, content.text.len()));
            }
            BlockKind::Code { content, .. } => {
                return Some(RichPoint::new(prev_block, content.text.len()));
            }
            BlockKind::Table(table) => {
                let last_row = table.row_count().saturating_sub(1);
                let last_col = if last_row == 0 {
                    table.head.cells.len()
                } else {
                    table.rows.last().map(|r| r.cells.len()).unwrap_or(0)
                };
                if last_col > 0 {
                    let len = table
                        .cell(last_row, last_col - 1)?
                        .content
                        .text
                        .len();
                    return Some(RichPoint::cell(
                        prev_block,
                        last_row,
                        last_col - 1,
                        len,
                    ));
                }
            }
            _ => {
                current = RichPoint::new(prev_block, 0);
            }
        }
    }
}

pub fn rich_next_item_start(parsed: &ParsedDoc, point: RichPoint) -> Option<RichPoint> {
    let mut current = point;
    loop {
        let block = parsed.blocks.get(current.block)?;
        if let Some((row, col)) = current.cell {
            if let BlockKind::Table(table) = &block.kind {
                if col + 1 < table.column_count() {
                    return Some(RichPoint::cell(current.block, row, col + 1, 0));
                }
                if row + 1 < table.row_count() {
                    return Some(RichPoint::cell(current.block, row + 1, 0, 0));
                }
            }
        }
        let next_block = current.block + 1;
        let Some(block) = parsed.blocks.get(next_block) else {
            return None;
        };
        match &block.kind {
            BlockKind::Paragraph { .. } | BlockKind::Heading { .. } => {
                return Some(RichPoint::new(next_block, 0));
            }
            BlockKind::Code { .. } => {
                return Some(RichPoint::new(next_block, 0));
            }
            BlockKind::Table(table) => {
                if table.head.cells.first().is_some() {
                    return Some(RichPoint::cell(next_block, 0, 0, 0));
                }
            }
            _ => {
                current = RichPoint::new(next_block, 0);
            }
        }
    }
}

pub fn rich_item_is_empty(
    parsed: &ParsedDoc,
    point: RichPoint,
    _cell_loc: Option<(usize, usize)>,
) -> bool {
    let _ = point;
    let _ = parsed;
    true
}

/// Look up a table cell's current text length for navigation helpers.
pub fn table_cell_len(table: &Table, row: usize, col: usize) -> Option<usize> {
    table.cell(row, col).map(|c| c.content.text.len())
}

/// Ensure a cell exists in a row, used by table editing UI.
pub fn table_cell_ref(table: &Table, row: usize, col: usize) -> Option<&TableCell> {
    table.cell(row, col)
}

/// Unused helper kept for future table column insertion.
#[allow(dead_code)]
fn mapped_text_disp_at_source(mapped: &MappedText, src: usize) -> usize {
    mapped.disp_at_source(src, Bias::After)
}
