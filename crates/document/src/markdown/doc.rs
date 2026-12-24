//! Editable Markdown document: byte-level transactions, undo/redo and
//! immutable snapshots.

use std::ops::Range;
use std::sync::Arc;

use super::model::{LineEnding, ParsedDoc};
use super::parse::parse_markdown;

/// A source selection pair `(anchor, head)` in source byte offsets.
pub type SourceSelection = (usize, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditTransaction {
    /// Edits relative to the source the transaction was computed from.
    pub edits: Vec<TextEdit>,
    /// Source selection to restore after the edit. `None` keeps the current
    /// selection unchanged.
    pub selection_after: Option<SourceSelection>,
}

impl EditTransaction {
    pub fn single(
        range: Range<usize>,
        replacement: impl Into<String>,
        selection_after: Option<SourceSelection>,
    ) -> Self {
        Self {
            edits: vec![TextEdit {
                range,
                replacement: replacement.into(),
            }],
            selection_after,
        }
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum DocumentError {
    #[error("This file is not valid UTF-8 text.")]
    InvalidUtf8,
    #[error("This file is too large to edit as a note.")]
    TooLarge,
    #[error("The edit does not fit the current document.")]
    InvalidEdit,
}

const MAX_NOTE_BYTES: usize = 32 * 1024 * 1024;

/// Decode bytes to UTF-8, stripping a UTF-8 BOM while remembering it.
pub fn decode_source_bytes(bytes: &[u8]) -> Result<(String, bool), DocumentError> {
    if bytes.len() > MAX_NOTE_BYTES {
        return Err(DocumentError::TooLarge);
    }
    let (bom, body) = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (true, &bytes[3..])
    } else {
        (false, bytes)
    };
    let text = std::str::from_utf8(body)
        .map_err(|_| DocumentError::InvalidUtf8)?
        .to_owned();
    Ok((text, bom))
}

/// Encode source back to bytes, restoring the original BOM marker.
pub fn encode_source_bytes(source: &str, bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(source.len() + 3);
    if bom {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    out.extend_from_slice(source.as_bytes());
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownSnapshot {
    pub source: Arc<str>,
    pub parsed: Arc<ParsedDoc>,
    pub line_ending: LineEnding,
    pub bom: bool,
    pub revision: u64,
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    forward: Vec<TextEdit>,
    inverse: Vec<TextEdit>,
    selection_before: SourceSelection,
    selection_after: Option<SourceSelection>,
}

const HISTORY_LIMIT: usize = 1000;

/// A Markdown document with history. Undo/redo always operate on exact
/// source patches, never on a regenerated rendering.
#[derive(Debug, Clone)]
pub struct MarkdownDocument {
    source: Arc<str>,
    parsed: Arc<ParsedDoc>,
    bom: bool,
    line_ending: LineEnding,
    revision: u64,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
}

impl MarkdownDocument {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DocumentError> {
        let (source, bom) = decode_source_bytes(bytes)?;
        let line_ending = LineEnding::detect(&source);
        let parsed = Arc::new(parse_markdown(&source));
        Ok(Self {
            source: Arc::from(source),
            parsed,
            bom,
            line_ending,
            revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
        })
    }

    pub fn from_source(source: impl Into<String>, bom: bool) -> Self {
        let source: String = source.into();
        let line_ending = LineEnding::detect(&source);
        let parsed = Arc::new(parse_markdown(&source));
        Self {
            source: Arc::from(source),
            parsed,
            bom,
            line_ending,
            revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn parsed(&self) -> &Arc<ParsedDoc> {
        &self.parsed
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn bom(&self) -> bool {
        self.bom
    }

    pub fn snapshot(&self) -> MarkdownSnapshot {
        MarkdownSnapshot {
            source: Arc::clone(&self.source),
            parsed: Arc::clone(&self.parsed),
            line_ending: self.line_ending,
            bom: self.bom,
            revision: self.revision,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        encode_source_bytes(&self.source, self.bom)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Apply a transaction of non-overlapping source edits.
    pub fn apply_transaction(
        &mut self,
        transaction: EditTransaction,
        selection_before: SourceSelection,
    ) -> Result<u64, DocumentError> {
        let edits = normalize_edits(&self.source, transaction.edits)?;
        if edits.is_empty() {
            return Ok(self.revision);
        }
        let inverse = invert_edits(&self.source, &edits)?;
        let new_source = apply_edits(&self.source, &edits)?;
        self.replace_source(new_source);
        self.revision += 1;
        self.undo.push(HistoryEntry {
            forward: edits,
            inverse,
            selection_before,
            selection_after: transaction.selection_after,
        });
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(self.revision)
    }

    pub fn undo(&mut self) -> Option<(u64, Option<SourceSelection>)> {
        let entry = self.undo.pop()?;
        let new_source = apply_edits(&self.source, &entry.inverse).ok()?;
        self.replace_source(new_source);
        self.revision += 1;
        let selection = Some(entry.selection_before);
        self.redo.push(entry);
        Some((self.revision, selection))
    }

    pub fn redo(&mut self) -> Option<(u64, Option<SourceSelection>)> {
        let entry = self.redo.pop()?;
        let new_source = apply_edits(&self.source, &entry.forward).ok()?;
        self.replace_source(new_source);
        self.revision += 1;
        let selection = entry.selection_after;
        self.undo.push(entry);
        Some((self.revision, selection))
    }

    /// Replace the whole source as an external reload or initial load.
    /// History is cleared and the revision advances.
    pub fn reload(&mut self, source: String, bom: bool) {
        self.replace_source(source);
        self.bom = bom;
        self.line_ending = LineEnding::detect(&self.source);
        self.undo.clear();
        self.redo.clear();
        self.revision += 1;
    }

    fn replace_source(&mut self, source: String) {
        self.parsed = Arc::new(parse_markdown(&source));
        self.source = Arc::from(source);
        self.line_ending = LineEnding::detect(&self.source);
    }
}

fn normalize_edits(
    source: &str,
    mut edits: Vec<TextEdit>,
) -> Result<Vec<TextEdit>, DocumentError> {
    edits.retain(|e| !(e.range.start == e.range.end && e.replacement.is_empty()));
    edits.sort_by_key(|e| (e.range.start, e.range.end));
    let mut prev_end = 0usize;
    for edit in &edits {
        if edit.range.start > edit.range.end
            || edit.range.end > source.len()
            || edit.range.start < prev_end
            || !source.is_char_boundary(edit.range.start)
            || !source.is_char_boundary(edit.range.end)
        {
            return Err(DocumentError::InvalidEdit);
        }
        prev_end = edit.range.end;
    }
    Ok(edits)
}

/// Apply a list of edits to a source string without touching a document.
/// Used by transient UI state and verification.
pub fn preview_edits(source: &str, edits: &[TextEdit]) -> Option<String> {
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

fn apply_edits(source: &str, edits: &[TextEdit]) -> Result<String, DocumentError> {
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for edit in edits {
        if edit.range.start < cursor
            || edit.range.end > source.len()
            || edit.range.start > edit.range.end
            || !source.is_char_boundary(edit.range.start)
            || !source.is_char_boundary(edit.range.end)
        {
            return Err(DocumentError::InvalidEdit);
        }
        out.push_str(&source[cursor..edit.range.start]);
        out.push_str(&edit.replacement);
        cursor = edit.range.end;
    }
    out.push_str(&source[cursor..]);
    Ok(out)
}

fn invert_edits(source: &str, edits: &[TextEdit]) -> Result<Vec<TextEdit>, DocumentError> {
    let mut inverse = Vec::with_capacity(edits.len());
    let mut delta: isize = 0;
    for edit in edits {
        if edit.range.end > source.len()
            || edit.range.start > edit.range.end
            || !source.is_char_boundary(edit.range.start)
            || !source.is_char_boundary(edit.range.end)
        {
            return Err(DocumentError::InvalidEdit);
        }
        let new_start = (edit.range.start as isize + delta) as usize;
        let inserted_len = edit.replacement.len();
        let deleted = source[edit.range.clone()].to_owned();
        inverse.push(TextEdit {
            range: new_start..new_start + inserted_len,
            replacement: deleted,
        });
        delta += inserted_len as isize - (edit.range.end - edit.range.start) as isize;
    }
    Ok(inverse)
}
