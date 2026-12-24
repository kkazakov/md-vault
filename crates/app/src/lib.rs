//! Crux application core for MD Vault.
//!
//! The core owns the active vault, document kind and read/edit mode, recents,
//! tree state, settings, navigation, Markdown revisions, and save/conflict
//! decisions. It performs no filesystem access and owns no widgets.

pub mod model;
pub mod types;
pub mod update;
pub mod view;

pub use model::Model;
pub use types::*;
pub use update::{AppCore, Effect};
pub use view::build_view;

#[cfg(test)]
mod tests;

pub use document::markdown::InlineFormat;
