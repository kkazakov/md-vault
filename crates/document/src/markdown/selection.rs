//! Selection types and mapping between rich display coordinates and source
//! byte offsets.

use std::ops::Range;

use super::model::{
    Bias, Block, BlockKind, InlineContent, ParsedDoc, Table,
};

/// A caret position inside an editable item in the rich view.
///
/// `offset` is a byte offset into the item's display text (for code blocks,
/// into the normalized code content).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RichPoint {
    pub block: usize,
    /// `(row, column)` for table cells; `None` for block-level content.
    pub cell: Option<(usize, usize)>,
    pub offset: usize,
}

impl RichPoint {
    pub fn new(block: usize, offset: usize) -> Self {
        Self {
            block,
            cell: None,
            offset,
        }
    }

    pub fn cell(block: usize, row: usize, col: usize, offset: usize) -> Self {
        Self {
            block,
            cell: Some((row, col)),
            offset,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RichSelection {
    pub anchor: RichPoint,
    pub head: RichPoint,
}

impl RichSelection {
    pub fn caret(point: RichPoint) -> Self {
        Self {
            anchor: point,
            head: point,
        }
    }

    pub fn is_caret(&self) -> bool {
        self.anchor == self.head
    }

    /// Ordered (start, end) points.
    pub fn ordered(&self) -> (RichPoint, RichPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// A borrowed editable item selected by a [`RichPoint`].
pub enum ItemRef<'a> {
    Inline(&'a InlineContent),
    Code(&'a super::model::MappedText),
}

impl ItemRef<'_> {
    pub fn len(&self) -> usize {
        match self {
            Self::Inline(c) => c.text.len(),
            Self::Code(t) => t.text.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ParsedDoc {
    /// Resolve the editable item referred to by a point, if valid.
    pub fn item<'a>(&'a self, point: &RichPoint) -> Option<ItemRef<'a>> {
        let block = self.blocks.get(point.block)?;
        match &block.kind {
            BlockKind::Paragraph { content, .. }
            | BlockKind::Heading { content, .. } => {
                if point.cell.is_some() {
                    return None;
                }
                Some(ItemRef::Inline(content))
            }
            BlockKind::Code { content, .. } => {
                if point.cell.is_some() {
                    return None;
                }
                Some(ItemRef::Code(content))
            }
            BlockKind::Table(table) => {
                let (row, col) = point.cell?;
                let cell = table.cell(row, col)?;
                Some(ItemRef::Inline(&cell.content))
            }
            _ => None,
        }
    }

    pub fn inline_content(&self, point: &RichPoint) -> Option<&InlineContent> {
        match self.item(point)? {
            ItemRef::Inline(c) => Some(c),
            ItemRef::Code(_) => None,
        }
    }

    pub fn code_content(&self, point: &RichPoint) -> Option<&super::model::MappedText> {
        match self.item(point)? {
            ItemRef::Code(c) => Some(c),
            ItemRef::Inline(_) => None,
        }
    }

    pub fn clamp_point(&self, mut point: RichPoint) -> Option<RichPoint> {
        let len = self.item(&point)?.len();
        point.offset = point.offset.min(len);
        Some(point)
    }

    /// Collapsed source position for a rich caret, including the context
    /// rules for inline markup boundaries.
    pub fn source_pos_for_rich_point(&self, point: RichPoint) -> Option<usize> {
        let block = self.blocks.get(point.block)?;
        match &block.kind {
            BlockKind::Paragraph { content, virtual_empty } => {
                if *virtual_empty {
                    return Some(self.source_len);
                }
                Some(content.caret_source_pos(point.offset))
            }
            BlockKind::Heading { content, .. } => {
                Some(content.caret_source_pos(point.offset))
            }
            BlockKind::Code { content, .. } => {
                let d = content.snap_disp(point.offset, Bias::After);
                if content.cells.is_empty() {
                    Some(content.source_range.start)
                } else {
                    Some(content.source_at_disp(d))
                }
            }
            BlockKind::Table(table) => {
                let (row, col) = point.cell?;
                let cell = table.cell(row, col)?;
                if cell.content.spans.is_empty() && cell.content.images.is_empty() {
                    Some(cell.content_range.start)
                } else {
                    Some(cell.content.caret_source_pos(point.offset))
                }
            }
            _ => None,
        }
    }

    /// Convert a rich selection to a source selection. A collapsed caret maps
    /// through the caret rules; a range maps to the minimal source bytes that
    /// produce the selected display text (including syntax for fully selected
    /// spans and inline formats).
    pub fn source_selection_for_rich(&self, sel: RichSelection) -> (usize, usize) {
        if sel.is_caret() {
            let pos = self
                .source_pos_for_rich_point(sel.anchor)
                .unwrap_or(0);
            return (pos, pos);
        }
        let (start, end) = sel.ordered();
        if start.block == end.block && start.cell == end.cell {
            if let Some(item) = self.item(&start) {
                match item {
                    ItemRef::Inline(content) => {
                        let range = normalize_disp_range(content, start.offset, end.offset);
                        if let Some(src) = content.source_bounds_for_disp(range) {
                            return (src.start, src.end);
                        }
                    }
                    ItemRef::Code(mapped) => {
                        let range = mapped.snap_disp(start.offset, Bias::After)
                            ..mapped.snap_disp(end.offset, Bias::Before);
                        if let Some(src) = mapped.source_range_for_disp(range) {
                            return (src.start, src.end);
                        }
                    }
                }
            }
        }
        let a = self.selection_edge_source(start, true).unwrap_or(0);
        let b = self
            .selection_edge_source(end, false)
            .unwrap_or(self.source_len);
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    }

    /// Source position of a selection edge for cross-item selections: start
    /// edges use the first deleted/selected byte, end edges the last.
    pub fn selection_edge_source(&self, point: RichPoint, is_start: bool) -> Option<usize> {
        let item = self.item(&point)?;
        match item {
            ItemRef::Inline(content) => {
                let len = content.text.len();
                let range = if is_start {
                    point.offset.min(len)..len
                } else {
                    0..point.offset.min(len)
                };
                if range.is_empty() {
                    return self.source_pos_for_rich_point(point);
                }
                let ranges = content.deletion_ranges(range);
                if is_start {
                    ranges.first().map(|r| r.start)
                } else {
                    ranges.last().map(|r| r.end)
                }
            }
            ItemRef::Code(mapped) => {
                let len = mapped.text.len();
                let disp = if is_start {
                    mapped.snap_disp(point.offset, Bias::After)..len
                } else {
                    0..mapped.snap_disp(point.offset, Bias::Before)
                };
                if disp.is_empty() {
                    return self.source_pos_for_rich_point(point);
                }
                mapped.source_range_for_disp(disp).map(|r| {
                    if is_start {
                        r.start
                    } else {
                        r.end
                    }
                })
            }
        }
    }

    /// Convert a source selection to a rich selection, snapping to the
    /// nearest editable position.
    pub fn rich_selection_for_source(&self, anchor: usize, head: usize) -> RichSelection {
        if anchor == head {
            let p = self.rich_point_for_source(anchor, Bias::After);
            return RichSelection::caret(p);
        }
        let (s, e) = if anchor <= head {
            (anchor, head)
        } else {
            (head, anchor)
        };
        let a = self.rich_point_for_source(s, Bias::After);
        let b = self.rich_point_for_source(e, Bias::Before);
        RichSelection { anchor: a, head: b }
    }

    /// Map a source byte offset to the nearest rich point.
    pub fn rich_point_for_source(&self, src: usize, bias: Bias) -> RichPoint {
        let src = src.min(self.source_len);
        let mut best: Option<(usize, RichPoint)> = None;
        let mut first_editable: Option<RichPoint> = None;
        let mut last_editable: Option<RichPoint> = None;

        for (block_idx, block) in self.blocks.iter().enumerate() {
            match &block.kind {
                BlockKind::Paragraph { content, .. }
                | BlockKind::Heading { content, .. } => {
                    let point = RichPoint::new(
                        block_idx,
                        content.disp_at_source(src, bias),
                    );
                    first_editable.get_or_insert(RichPoint::new(block_idx, 0));
                    last_editable = Some(RichPoint::new(
                        block_idx,
                        content.text.len(),
                    ));
                    let dist = distance_to_range(src, &block_range(block, content.text.len()));
                    if dist == 0 {
                        return point;
                    }
                    if best.as_ref().is_none_or(|(d, _)| dist < *d) {
                        best = Some((dist, point));
                    }
                }
                BlockKind::Code { content, .. } => {
                    let point = RichPoint::new(
                        block_idx,
                        content.disp_at_source(src, bias),
                    );
                    first_editable.get_or_insert(RichPoint::new(block_idx, 0));
                    last_editable = Some(RichPoint::new(
                        block_idx,
                        content.text.len(),
                    ));
                    let dist = distance_to_range(
                        src,
                        &range_of(block.range.start, block.range.end),
                    );
                    let content_dist = distance_to_range(src, &content.source_range);
                    let dist = dist.min(content_dist);
                    if content.source_range.start <= src
                        && src <= content.source_range.end
                    {
                        return point;
                    }
                    if best.as_ref().is_none_or(|(d, _)| dist < *d) {
                        best = Some((dist, point));
                    }
                }
                BlockKind::Table(table) => {
                    for (row, row_data) in std::iter::once((0usize, &table.head))
                        .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
                    {
                        for (col, cell) in row_data.cells.iter().enumerate() {
                            let point = RichPoint::cell(
                                block_idx,
                                row,
                                col,
                                cell.content.disp_at_source(src, bias),
                            );
                            first_editable.get_or_insert(RichPoint::cell(
                                block_idx, row, col, 0,
                            ));
                            last_editable = Some(RichPoint::cell(
                                block_idx,
                                row,
                                col,
                                cell.content.text.len(),
                            ));
                            let cr = cell.content_range.clone();
                            if cr.start <= src && src <= cr.end {
                                return point;
                            }
                            let dist = distance_to_range(src, &cr);
                            if best.as_ref().is_none_or(|(d, _)| dist < *d) {
                                best = Some((dist, point));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        best.map(|(_, p)| p)
            .or(first_editable)
            .or(last_editable)
            .unwrap_or(RichPoint::new(0, 0))
    }
}

fn block_range(block: &Block, len: usize) -> Range<usize> {
    let _ = len;
    block.range.clone()
}

fn range_of(start: usize, end: usize) -> Range<usize> {
    start..end
}

fn distance_to_range(pos: usize, range: &Range<usize>) -> usize {
    if pos < range.start {
        range.start - pos
    } else if pos > range.end {
        pos - range.end
    } else {
        0
    }
}

fn normalize_disp_range(content: &InlineContent, a: usize, b: usize) -> Range<usize> {
    let (s, e) = if a <= b { (a, b) } else { (b, a) };
    let s = content.snap_disp(s, Bias::After).min(content.text.len());
    let e = content.snap_disp(e, Bias::Before).min(content.text.len());
    s.min(e)..s.max(e)
}

/// Helper for tables: iterate cells in document display order.
pub fn table_cells(table: &Table) -> impl Iterator<Item = (usize, usize, &super::model::TableCell)> {
    std::iter::once((0usize, &table.head))
        .chain(table.rows.iter().enumerate().map(|(i, r)| (i + 1, r)))
        .flat_map(|(row, row_data)| {
            row_data
                .cells
                .iter()
                .enumerate()
                .map(move |(col, cell)| (row, col, cell))
        })
}
