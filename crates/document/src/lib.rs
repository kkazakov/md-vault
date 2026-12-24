//! Document model shared between the Crux core and the desktop shell.
//!
//! This crate owns pure document logic: file classification, Markdown source
//! ranges and edit transactions, undo/redo, static HTML parsing and link
//! resolution rules. It performs no filesystem access and no layout.

pub mod classify;
pub mod html;
pub mod links;
pub mod markdown;

pub use classify::{
    ALLOWED_SUFFIXES, DocumentKind, NameError, classify_file_name, classify_path,
    validate_new_folder_name, validate_new_note_name,
};
pub use links::{
    LinkKind, ResolvedLink, classify_link_destination, resolve_local_relative,
    wiki_target_path,
};
