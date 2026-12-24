//! Markdown parsing, mapping, editing and document state.

pub mod doc;
pub mod inline;
pub mod model;
pub mod ops;
pub mod parse;
pub mod raw;
pub mod selection;

pub use doc::{
    DocumentError, EditTransaction, MarkdownDocument, MarkdownSnapshot, SourceSelection,
    TextEdit, decode_source_bytes, encode_source_bytes, preview_edits,
};
pub use model::*;
pub use ops::{InlineFormat, ListKind, Ops};
pub use parse::parse_markdown;
pub use selection::{ItemRef, RichPoint, RichSelection};

#[cfg(test)]
mod tests;
