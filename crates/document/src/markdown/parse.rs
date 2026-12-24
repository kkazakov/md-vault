//! Parses Markdown into a lossless block model with byte ranges.

use std::ops::Range;

use super::inline::build_inline;
use super::model::{
    Block, BlockKind, HeadingMarker, ImageBlock, InlineContent, LineEnding,
    ListContext, ListMarker, ListMarkerKind, MappedText, OpaqueKind, ParsedDoc,
    Table, TableAlign, TableCell, TableRow,
};
use super::raw::{
    RawKind, RawNode, RawTag, build_raw_tree,
};

#[derive(Clone, Default)]
struct WalkCtx {
    quote_depth: u8,
    list: Option<ListContext>,
}

pub fn parse_markdown(source: &str) -> ParsedDoc {
    let line_ending = LineEnding::detect(source);
    let roots = build_raw_tree(source);
    let mut blocks: Vec<Block> = Vec::new();
    let ctx = WalkCtx::default();
    let mut prev_end = 0usize;

    for node in &roots {
        if node.range.start > prev_end {
            maybe_emit_gap(source, prev_end..node.range.start, &mut blocks);
        }
        let mut slot = None;
        walk_node(source, node, &ctx, &mut slot, &mut blocks);
        prev_end = prev_end.max(node.range.end);
    }
    if source.len() > prev_end {
        maybe_emit_gap(source, prev_end..source.len(), &mut blocks);
    }

    let has_editable = blocks.iter().any(|b| {
        matches!(
            b.kind,
            BlockKind::Paragraph { .. }
                | BlockKind::Heading { .. }
                | BlockKind::Code { .. }
                | BlockKind::Table(_)
        )
    });
    if !has_editable {
        blocks.push(Block {
            kind: BlockKind::Paragraph {
                content: InlineContent {
                    source_range: source.len()..source.len(),
                    ..InlineContent::default()
                },
                virtual_empty: true,
            },
            range: source.len()..source.len(),
            quote_depth: 0,
            list: None,
            marker: None,
        });
    }

    ParsedDoc {
        blocks,
        line_ending,
        source_len: source.len(),
    }
}

fn maybe_emit_gap(source: &str, gap: Range<usize>, blocks: &mut Vec<Block>) {
    if gap.start >= gap.end {
        return;
    }
    let slice = &source[gap.clone()];
    if !slice.chars().any(|c| !c.is_whitespace()) {
        return;
    }
    let trimmed = trim_ws_range(source, gap);
    if trimmed.start >= trimmed.end {
        return;
    }
    blocks.push(Block {
        kind: BlockKind::Opaque {
            kind: OpaqueKind::Unparsed,
        },
        range: trimmed,
        quote_depth: 0,
        list: None,
        marker: None,
    });
}

fn attach(
    ctx: &WalkCtx,
    slot: &mut Option<ListMarker>,
    kind: BlockKind,
    range: Range<usize>,
    blocks: &mut Vec<Block>,
) {
    let mut block = Block {
        kind,
        range,
        quote_depth: ctx.quote_depth,
        list: ctx.list,
        marker: None,
    };
    if let Some(marker) = slot.take() {
        block.list = Some(ListContext {
            depth: marker.depth,
            has_marker: true,
        });
        block.marker = Some(marker);
    } else if let Some(list) = ctx.list {
        block.list = Some(ListContext {
            depth: list.depth,
            has_marker: false,
        });
    }
    blocks.push(block);
}

fn walk_node(
    source: &str,
    node: &RawNode,
    ctx: &WalkCtx,
    slot: &mut Option<ListMarker>,
    blocks: &mut Vec<Block>,
) {
    match &node.kind {
        RawKind::Element { tag, children } => match tag {
            RawTag::Paragraph => {
                let mut content = build_inline(source, children);
                if !content.images.is_empty() && is_image_only(&content) {
                    let images: Vec<_> = content.images.clone();
                    for image in images {
                        attach(
                            ctx,
                            slot,
                            BlockKind::Image(ImageBlock {
                                src: image.src,
                                title: image.title,
                                alt: image.alt,
                                outer_range: image.outer_src.clone(),
                            }),
                            image.outer_src,
                            blocks,
                        );
                    }
                    return;
                }
                if content.spans.is_empty() && content.images.is_empty() {
                    let trimmed = trim_end_line_endings(source, node.range.clone());
                    content.source_range = trimmed.start..trimmed.start;
                } else {
                    content.source_range = inline_bounds(&content);
                }
                let range = content.source_range.clone();
                attach(
                    ctx,
                    slot,
                    BlockKind::Paragraph {
                        content,
                        virtual_empty: false,
                    },
                    range,
                    blocks,
                );
            }
            RawTag::Heading(level) => {
                let mut content = build_inline(source, children);
                let content_bounds = inline_bounds(&content);
                content.source_range = content_bounds.clone();
                let block_range = trim_end_line_endings(source, node.range.clone());
                let marker = compute_heading_marker(
                    source,
                    &node.range,
                    &block_range,
                    *level,
                    &content_bounds,
                );
                attach(
                    ctx,
                    slot,
                    BlockKind::Heading {
                        level: *level,
                        content,
                        marker,
                    },
                    block_range,
                    blocks,
                );
            }
            RawTag::BlockQuote => {
                let inner = WalkCtx {
                    quote_depth: ctx.quote_depth.saturating_add(1),
                    list: ctx.list,
                };
                for child in children {
                    walk_node(source, child, &inner, slot, blocks);
                }
            }
            RawTag::List { start } => {
                let depth = ctx.list.map(|l| l.depth + 1).unwrap_or(0);
                let ordered = start.is_some();
                let mut number = start.unwrap_or(1);
                for child in children {
                    if let RawKind::Element {
                        tag: RawTag::Item,
                        children: item_children,
                    } = &child.kind
                    {
                        let marker = parse_item_marker(
                            source,
                            &child.range,
                            depth,
                            ordered,
                            number,
                        );
                        number += 1;
                        let item_ctx = WalkCtx {
                            quote_depth: ctx.quote_depth,
                            list: Some(ListContext {
                                depth,
                                has_marker: false,
                            }),
                        };
                        let mut item_slot = Some(marker);
                        walk_item_children(
                            source,
                            item_children,
                            &item_ctx,
                            &mut item_slot,
                            blocks,
                        );
                        if let Some(marker) = item_slot.take() {
                            // Empty item: keep a visible, editable paragraph so
                            // the marker and caret survive.
                            let pos = marker.prefix_range.end.min(source.len());
                            attach(
                                &item_ctx,
                                &mut Some(marker),
                                BlockKind::Paragraph {
                                    content: InlineContent {
                                        source_range: pos..pos,
                                        ..InlineContent::default()
                                    },
                                    virtual_empty: false,
                                },
                                pos..pos,
                                blocks,
                            );
                        }
                    }
                }
            }
            RawTag::Item => {
                let marker = parse_item_marker(
                    source,
                    &node.range,
                    ctx.list.map(|l| l.depth + 1).unwrap_or(0),
                    false,
                    1,
                );
                let mut item_slot = Some(marker);
                walk_item_children(source, children, ctx, &mut item_slot, blocks);
            }
            RawTag::CodeBlock { fenced, info } => {
                if *fenced {
                    build_fenced_code(source, node, info, ctx, slot, blocks);
                } else {
                    let range = trim_end_line_endings(source, node.range.clone());
                    attach(
                        ctx,
                        slot,
                        BlockKind::Opaque {
                            kind: OpaqueKind::IndentedCode,
                        },
                        range,
                        blocks,
                    );
                }
            }
            RawTag::HtmlBlock => {
                let range = trim_end_line_endings(source, node.range.clone());
                attach(
                    ctx,
                    slot,
                    BlockKind::Opaque {
                        kind: OpaqueKind::HtmlBlock,
                    },
                    range,
                    blocks,
                );
            }
            RawTag::FootnoteDefinition(_) => {
                let range = trim_end_line_endings(source, node.range.clone());
                attach(
                    ctx,
                    slot,
                    BlockKind::Opaque {
                        kind: OpaqueKind::Footnote,
                    },
                    range,
                    blocks,
                );
            }
            RawTag::MetadataBlock => {
                let range = node.range.clone();
                attach(
                    ctx,
                    slot,
                    BlockKind::Frontmatter,
                    range,
                    blocks,
                );
            }
            RawTag::Table { aligns } => {
                let table = build_table(source, node, aligns);
                let range = trim_end_line_endings(source, node.range.clone());
                attach(ctx, slot, BlockKind::Table(table), range, blocks);
            }
            RawTag::Other => {
                for child in children {
                    walk_node(source, child, ctx, slot, blocks);
                }
            }
            _ => {}
        },
        RawKind::Rule => {
            let range = trim_end_line_endings(source, node.range.clone());
            attach(ctx, slot, BlockKind::Rule, range, blocks);
        }
        RawKind::Gap => {}
        _ => {
            // Inline nodes at block level: wrap in an implicit paragraph.
            let single = [node.clone()];
            let content = build_inline(source, &single);
            if content.text.is_empty() && content.images.is_empty() {
                return;
            }
            let range = inline_bounds(&content);
            attach(
                ctx,
                slot,
                BlockKind::Paragraph {
                    content,
                    virtual_empty: false,
                },
                range,
                blocks,
            );
        }
    }
}

fn walk_item_children(
    source: &str,
    children: &[RawNode],
    ctx: &WalkCtx,
    slot: &mut Option<ListMarker>,
    blocks: &mut Vec<Block>,
) {
    let mut pending: Vec<RawNode> = Vec::new();
    for child in children {
        let is_block = child.is_block_container();
        if is_block {
            flush_inline_item(source, &mut pending, ctx, slot, blocks);
            if matches!(child.tag(), Some(RawTag::List { .. })) {
                let mut nested_slot = None;
                walk_node(source, child, ctx, &mut nested_slot, blocks);
            } else {
                walk_node(source, child, ctx, slot, blocks);
            }
        } else {
            pending.push(child.clone());
        }
    }
    flush_inline_item(source, &mut pending, ctx, slot, blocks);
}

fn flush_inline_item(
    source: &str,
    pending: &mut Vec<RawNode>,
    ctx: &WalkCtx,
    slot: &mut Option<ListMarker>,
    blocks: &mut Vec<Block>,
) {
    if pending.is_empty() {
        return;
    }
    let nodes = std::mem::take(pending);
    let mut content = build_inline(source, &nodes);
    if !content.images.is_empty() && is_image_only(&content) {
        let images: Vec<_> = content.images.clone();
        for image in images {
            attach(
                ctx,
                slot,
                BlockKind::Image(ImageBlock {
                    src: image.src,
                    title: image.title,
                    alt: image.alt,
                    outer_range: image.outer_src.clone(),
                }),
                image.outer_src,
                blocks,
            );
        }
        return;
    }
    if content.spans.is_empty() && content.images.is_empty() {
        return;
    }
    content.source_range = inline_bounds(&content);
    let range = content.source_range.clone();
    attach(
        ctx,
        slot,
        BlockKind::Paragraph {
            content,
            virtual_empty: false,
        },
        range,
        blocks,
    );
}

fn inline_bounds(content: &InlineContent) -> Range<usize> {
    let mut start = usize::MAX;
    let mut end = 0usize;
    for span in &content.spans {
        start = start.min(span.outer_src.start);
        end = end.max(span.outer_src.end);
    }
    for image in &content.images {
        start = start.min(image.outer_src.start);
        end = end.max(image.outer_src.end);
    }
    if start == usize::MAX {
        0..0
    } else {
        start..end
    }
}

fn is_image_only(content: &InlineContent) -> bool {
    let mut covered = content
        .images
        .iter()
        .map(|i| i.disp.clone())
        .collect::<Vec<_>>();
    covered.sort_by_key(|r| r.start);
    let mut pos = 0usize;
    for r in covered {
        if r.start > pos
            && content.text[pos..r.start].chars().any(|c| !c.is_whitespace())
        {
            return false;
        }
        pos = pos.max(r.end);
    }
    if pos < content.text.len()
        && content.text[pos..].chars().any(|c| !c.is_whitespace())
    {
        return false;
    }
    true
}

fn compute_heading_marker(
    source: &str,
    original: &Range<usize>,
    block_range: &Range<usize>,
    level: u8,
    content_bounds: &Range<usize>,
) -> HeadingMarker {
    let start = original.start.min(source.len());
    let end = block_range.end;
    let mut pos = start;
    let mut spaces = 0;
    while spaces < 3 && source.as_bytes().get(pos) == Some(&b' ') {
        pos += 1;
        spaces += 1;
    }
    let mut hashes = 0;
    while source.as_bytes().get(pos) == Some(&b'#') && hashes < 7 {
        pos += 1;
        hashes += 1;
    }
    let atx_candidate = (1..=6).contains(&hashes)
        && (pos >= end
            || matches!(
                source.as_bytes().get(pos),
                Some(b' ') | Some(b'\t')
            ));
    if atx_candidate {
        let marker_end = if content_bounds.start >= start
            && content_bounds.start <= end
            && content_bounds.start > pos
        {
            content_bounds.start
        } else {
            let mut p = pos;
            while p < end
                && matches!(source.as_bytes().get(p), Some(b' ') | Some(b'\t'))
            {
                p += 1;
            }
            p
        };
        return HeadingMarker::Atx {
            marker_range: start..marker_end.max(pos),
        };
    }
    // Setext underline: final non-empty line of the block.
    let last_line_start = find_line_start(source, end);
    let underline_start = last_line_start;
    let mut u = underline_start;
    while u < end && matches!(source.as_bytes().get(u), Some(b' ') | Some(b'\t')) {
        u += 1;
    }
    let mut ch = None;
    let mut v = u;
    while v < end {
        let c = source.as_bytes()[v];
        match c {
            b'=' | b'-' => {
                if ch.is_none() {
                    ch = Some(c);
                }
                if ch != Some(c) {
                    ch = None;
                    break;
                }
                v += 1;
            }
            b' ' | b'\t' | b'\r' | b'\n' => v += 1,
            _ => {
                ch = None;
                break;
            }
        }
    }
    if let Some(c) = ch {
        let setext_level = if c == b'=' { 1 } else { 2 };
        if setext_level == level || true {
            return HeadingMarker::Setext {
                underline_range: underline_start..end,
            };
        }
    }
    HeadingMarker::Atx {
        marker_range: start..start.min(end),
    }
}

fn build_fenced_code(
    source: &str,
    node: &RawNode,
    info: &str,
    ctx: &WalkCtx,
    slot: &mut Option<ListMarker>,
    blocks: &mut Vec<Block>,
) {
    let start = node.range.start;
    let opening_end = line_content_end(source, start);
    let opening_eol_end = skip_line_ending(source, opening_end);
    let opening = &source[start..opening_end];
    let trimmed = opening.trim_start_matches(' ');
    let fence_char = trimmed.as_bytes().first().copied().unwrap_or(b'`');
    let fence_len = trimmed
        .bytes()
        .take_while(|&b| b == fence_char)
        .count();
    let mut content_end = node.range.end.min(source.len());
    let mut closing_end = node.range.end.min(source.len());
    let mut scan = opening_eol_end;
    while scan < node.range.end {
        let line_end = line_content_end(source, scan);
        let line = &source[scan..line_end];
        let s = line.trim_start_matches(' ');
        if s.len() >= fence_len
            && s.bytes().take_while(|&b| b == fence_char).count() >= fence_len
            && s.bytes().skip_while(|&b| b == fence_char).all(|b| b == b' ' || b == b'\t')
        {
            content_end = scan;
            closing_end = line_end;
            break;
        }
        let next = skip_line_ending(source, line_end);
        if next <= scan {
            break;
        }
        scan = next;
    }
    let content_range = if opening_eol_end <= content_end {
        opening_eol_end..content_end
    } else {
        opening_eol_end..opening_eol_end
    };
    let content = MappedText::from_source_normalized(source, content_range.clone());
    let fence_end = trim_end_line_endings(source, start..closing_end).end;
    let block_range = start..fence_end;
    attach(
        ctx,
        slot,
        BlockKind::Code {
            info: info.to_owned(),
            content,
            content_range,
            fence_range: block_range.clone(),
        },
        block_range,
        blocks,
    );
}

fn build_table(source: &str, node: &RawNode, aligns: &[TableAlign]) -> Table {
    let children = node.children();
    let mut head: Option<TableRow> = None;
    let mut rows: Vec<TableRow> = Vec::new();
    let mut head_range_end = node.range.start;
    let mut first_row_start: Option<usize> = None;

    for child in children {
        match child.tag() {
            Some(RawTag::TableHead) => {
                head = Some(build_row(source, child));
                head_range_end = child.range.end;
            }
            Some(RawTag::TableRow) => {
                if first_row_start.is_none() {
                    first_row_start = Some(child.range.start);
                }
                rows.push(build_row(source, child));
            }
            _ => {}
        }
    }
    let empty_row = TableRow {
        range: head_range_end..head_range_end,
        cells: Vec::new(),
    };
    let head = head.unwrap_or(empty_row);
    let delim_end = first_row_start.unwrap_or(node.range.end);
    let delimiter_range = trim_end_line_endings(
        source,
        head_range_end.min(delim_end)..delim_end.min(node.range.end),
    );
    Table {
        alignments: aligns.to_vec(),
        head,
        rows,
        delimiter_range,
        full_range: node.range.clone(),
    }
}

fn build_row(source: &str, node: &RawNode) -> TableRow {
    let mut cells = Vec::new();
    for child in node.children() {
        if matches!(child.tag(), Some(RawTag::TableCell)) {
            cells.push(build_cell(source, child));
        }
    }
    TableRow {
        range: node.range.clone(),
        cells,
    }
}

fn build_cell(source: &str, node: &RawNode) -> TableCell {
    let mut content = build_inline(source, node.children());
    let mut cs = node.range.start;
    let mut ce = node.range.end.min(source.len());
    if cs < ce && matches!(source.as_bytes()[cs], b' ' | b'\t') {
        cs += 1;
    }
    if ce > cs && matches!(source.as_bytes()[ce - 1], b' ' | b'\t') {
        ce -= 1;
    }
    let content_range = cs..ce;
    if content.spans.is_empty() && content.images.is_empty() {
        content.source_range = content_range.clone();
    } else {
        content.source_range = inline_bounds(&content);
    }
    TableCell {
        range: node.range.clone(),
        content_range,
        content,
    }
}

fn parse_item_marker(
    source: &str,
    item_range: &Range<usize>,
    depth: usize,
    ordered: bool,
    number: u64,
) -> ListMarker {
    let token_start = item_range.start.min(source.len());
    let line_start = find_line_start(source, token_start);
    let indent_len = token_start - line_start;
    let token_end;
    let mut kind = ListMarkerKind::Bullet;
    let mut bullet_char = '-';
    let mut ordered_delim = '.';
    let mut parsed_number = number;

    let bytes = source.as_bytes();
    if ordered && bytes.get(token_start).is_some_and(|b| b.is_ascii_digit()) {
        let mut p = token_start;
        while p < source.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if let Ok(n) = source[token_start..p].parse::<u64>() {
            parsed_number = n;
        }
        if matches!(bytes.get(p), Some(b'.') | Some(b')')) {
            ordered_delim = bytes[p] as char;
            token_end = p + 1;
            kind = ListMarkerKind::Ordered;
        } else {
            token_end = p;
            kind = ListMarkerKind::Ordered;
        }
    } else if matches!(bytes.get(token_start), Some(b'-') | Some(b'+') | Some(b'*')) {
        bullet_char = bytes[token_start] as char;
        token_end = token_start + 1;
        kind = ListMarkerKind::Bullet;
    } else {
        // Fallback for unusual items: treat the first byte as a bullet.
        token_end = (token_start + 1).min(item_range.end);
    }
    let token_range = token_start..token_end;

    let mut p = token_end;
    while p < source.len() && matches!(bytes.get(p), Some(b' ') | Some(b'\t')) {
        p += 1;
    }
    let mut task_range = None;
    let mut checked = false;
    if kind == ListMarkerKind::Bullet
        && matches!(bytes.get(p), Some(b'['))
        && matches!(bytes.get(p + 1), Some(b' ') | Some(b'x') | Some(b'X'))
        && matches!(bytes.get(p + 2), Some(b']'))
    {
        task_range = Some(p..p + 3);
        checked = !matches!(bytes.get(p + 1), Some(b' '));
        kind = ListMarkerKind::Task;
        p += 3;
        while p < source.len() && matches!(bytes.get(p), Some(b' ') | Some(b'\t')) {
            p += 1;
        }
    }
    let content_start = p.min(item_range.end.max(token_end));
    ListMarker {
        depth,
        kind,
        number: if ordered { number } else { parsed_number },
        checked,
        prefix_range: line_start..content_start.max(token_end),
        token_range,
        task_range,
        indent_len,
        bullet_char,
        ordered_delim,
    }
}

fn find_line_start(source: &str, pos: usize) -> usize {
    let pos = pos.min(source.len());
    source[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

fn line_content_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = start.min(source.len());
    while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    i
}

fn skip_line_ending(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    if pos >= bytes.len() {
        return pos;
    }
    match bytes[pos] {
        b'\r' => {
            if bytes.get(pos + 1) == Some(&b'\n') {
                pos + 2
            } else {
                pos + 1
            }
        }
        b'\n' => pos + 1,
        _ => pos,
    }
}

pub fn trim_end_line_endings(source: &str, range: Range<usize>) -> Range<usize> {
    let bytes = source.as_bytes();
    let mut end = range.end.min(source.len()).max(range.start.min(source.len()));
    let start = range.start.min(source.len());
    while end > start && matches!(bytes.get(end - 1), Some(b'\r') | Some(b'\n')) {
        end -= 1;
    }
    start..end
}

fn trim_ws_range(source: &str, range: Range<usize>) -> Range<usize> {
    let slice = &source[range.clone()];
    let mut start = range.start;
    for (off, c) in slice.char_indices() {
        if c.is_whitespace() {
            start = range.start + off + c.len_utf8();
        } else {
            break;
        }
    }
    if start >= range.end {
        return start..start;
    }
    let mut tail = range.end;
    for (off, c) in source[start..range.end].char_indices().rev() {
        if c.is_whitespace() {
            tail = start + off;
        } else {
            break;
        }
    }
    start..tail.max(start)
}
