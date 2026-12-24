//! File classification and filename validation.
//!
//! One literal suffix allowlist governs the tree, launch arguments and
//! document links: `.md`, `.html`, `.htm`.

use std::ffi::OsStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocumentKind {
    Markdown,
    Html,
}

impl DocumentKind {
    pub fn is_markdown(self) -> bool {
        matches!(self, Self::Markdown)
    }

    pub fn is_html(self) -> bool {
        matches!(self, Self::Html)
    }
}

/// The single suffix allowlist. Matching is literal and case-sensitive.
pub const ALLOWED_SUFFIXES: [&str; 3] = [".md", ".html", ".htm"];

/// Classify a single path component (a file name, never a path) by its
/// suffix. Returns `None` for every other suffix, including `.markdown`,
/// `.txt`, `.md.bak` and `.html.bak`.
pub fn classify_file_name(name: &OsStr) -> Option<DocumentKind> {
    let bytes = os_str_bytes(name);
    if bytes.ends_with(b".md") {
        Some(DocumentKind::Markdown)
    } else if bytes.ends_with(b".html") || bytes.ends_with(b".htm") {
        Some(DocumentKind::Html)
    } else {
        None
    }
}

#[cfg(unix)]
fn os_str_bytes(name: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn os_str_bytes(name: &OsStr) -> Vec<u8> {
    name.to_string_lossy().as_bytes().to_vec()
}

/// Classify a path by its final component's literal suffix.
pub fn classify_path(path: &std::path::Path) -> Option<DocumentKind> {
    path.file_name().and_then(classify_file_name)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("Enter a file name.")]
    Empty,
    #[error("Names cannot contain path separators.")]
    Separator,
    #[error("Names cannot contain control characters.")]
    Control,
    #[error("That name is not valid on this platform.")]
    Invalid,
    #[error("That name is reserved by the operating system.")]
    Reserved,
    #[error("New notes must be Markdown, not HTML.")]
    HtmlNotAllowed,
    #[error("A name needs at least one character before the extension.")]
    MissingStem,
}

fn check_component(name: &str) -> Result<(), NameError> {
    if name.is_empty() || name.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if name.contains('/') || name.contains('\\') {
        return Err(NameError::Separator);
    }
    if name.chars().any(|c| c.is_control() || c == '\0') {
        return Err(NameError::Control);
    }
    if name == "." || name == ".." {
        return Err(NameError::Invalid);
    }
    if name.starts_with(' ') || name.ends_with(' ') || name.ends_with('.') {
        return Err(NameError::Invalid);
    }
    // Windows reserved device names, rejected on every platform so a vault
    // remains portable.
    let stem_upper = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem_upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
    ) || (stem_upper.len() == 4
        && (stem_upper.starts_with("COM") || stem_upper.starts_with("LPT"))
        && stem_upper.as_bytes()[3].is_ascii_digit()
        && stem_upper.as_bytes()[3] != b'0');
    if reserved {
        return Err(NameError::Reserved);
    }
    if name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')) {
        return Err(NameError::Invalid);
    }
    Ok(())
}

/// Validate a new folder name: exactly one component.
pub fn validate_new_folder_name(name: &str) -> Result<String, NameError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(NameError::Empty);
    }
    // Reject surrounding whitespace rather than silently trimming it.
    if trimmed != name {
        return Err(NameError::Invalid);
    }
    check_component(name)?;
    Ok(name.to_owned())
}

/// Validate a new note name.
///
/// New notes are Markdown only: `.md` is appended when missing, and `.html`
/// or `.htm` names are rejected. Returns the final file name.
pub fn validate_new_note_name(name: &str) -> Result<String, NameError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(NameError::Empty);
    }
    check_component(name)?;
    if name.ends_with(".html") || name.ends_with(".htm") {
        return Err(NameError::HtmlNotAllowed);
    }
    let final_name = if name.ends_with(".md") {
        name.to_owned()
    } else {
        format!("{name}.md")
    };
    if final_name.len() <= 3 || final_name.strip_suffix(".md") == Some("") {
        return Err(NameError::MissingStem);
    }
    Ok(final_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn suffix_allowlist_is_literal() {
        for (name, expected) in [
            ("note.md", Some(DocumentKind::Markdown)),
            ("page.html", Some(DocumentKind::Html)),
            ("old.htm", Some(DocumentKind::Html)),
            ("note.markdown", None),
            ("note.txt", None),
            ("note.md.bak", None),
            ("note.html.bak", None),
            ("note.MD", None),
            ("note.HTML", None),
            ("md", None),
        ] {
            assert_eq!(classify_file_name(OsStr::new(name)), expected, "{name}");
        }
    }

    #[test]
    fn new_note_names() {
        assert_eq!(validate_new_note_name("Note").unwrap(), "Note.md");
        assert_eq!(validate_new_note_name("Note.md").unwrap(), "Note.md");
        assert_eq!(validate_new_note_name("v1.2 notes").unwrap(), "v1.2 notes.md");
        assert_eq!(
            validate_new_note_name("page.html"),
            Err(NameError::HtmlNotAllowed)
        );
        assert_eq!(
            validate_new_note_name("page.htm"),
            Err(NameError::HtmlNotAllowed)
        );
        assert_eq!(
            validate_new_note_name("../evil"),
            Err(NameError::Separator)
        );
        assert_eq!(validate_new_note_name("a/b"), Err(NameError::Separator));
        assert_eq!(validate_new_note_name("a\\b"), Err(NameError::Separator));
        assert_eq!(validate_new_note_name(""), Err(NameError::Empty));
        assert_eq!(validate_new_note_name(".md"), Err(NameError::MissingStem));
        assert_eq!(validate_new_note_name("CON"), Err(NameError::Reserved));
        assert_eq!(validate_new_note_name("nul.txt"), Err(NameError::Reserved));
    }

    #[test]
    fn new_folder_names() {
        assert_eq!(validate_new_folder_name("notes").unwrap(), "notes");
        assert!(validate_new_folder_name("two words").is_ok());
        assert_eq!(
            validate_new_folder_name("a:b"),
            Err(NameError::Invalid)
        );
        assert_eq!(validate_new_folder_name(".."), Err(NameError::Invalid));
    }
}
