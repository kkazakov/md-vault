//! Link resolution rules shared by parsing, navigation and image loading.
//!
//! No filesystem access lives here: these are pure decisions about strings
//! and lexical paths. The desktop layer revalidates them against the real
//! filesystem at the moment of the operation.

use std::path::{Component, Path, PathBuf};

use crate::classify::{classify_path, DocumentKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    /// Relative path inside the vault, possibly with a fragment.
    Local {
        relative: String,
        fragment: Option<String>,
    },
    /// Same-document fragment.
    Anchor { fragment: String },
    /// Anything with a scheme, protocol-relative URL or absolute path.
    External,
    /// `[[target]]` or `[[target|label]]`.
    Wiki { target: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLink {
    pub kind: LinkKind,
    pub raw: String,
}

/// Classify a Markdown link destination. Only vault-local relative links
/// are ever candidates for file reads; everything else is inert.
pub fn classify_link_destination(raw: &str) -> ResolvedLink {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ResolvedLink {
            kind: LinkKind::External,
            raw: raw.to_owned(),
        };
    }
    if let Some(inner) = trimmed.strip_prefix("[[") {
        if let Some(inner) = inner.strip_suffix("]]") {
            let target = inner.split('|').next().unwrap_or(inner).trim();
            if is_valid_wiki_target(target) {
                return ResolvedLink {
                    kind: LinkKind::Wiki {
                        target: target.to_owned(),
                    },
                    raw: raw.to_owned(),
                };
            }
        }
    }
    if let Some(fragment) = trimmed.strip_prefix('#') {
        return ResolvedLink {
            kind: LinkKind::Anchor {
                fragment: fragment.to_owned(),
            },
            raw: raw.to_owned(),
        };
    }
    if is_external(trimmed) {
        return ResolvedLink {
            kind: LinkKind::External,
            raw: raw.to_owned(),
        };
    }
    // Split fragment before percent-decoding: fragments are not file names.
    let (path_part, fragment) = match trimmed.split_once('#') {
        Some((p, f)) => (p, Some(f.to_owned())),
        None => (trimmed, None),
    };
    // A query string is not meaningful for local files; treat it as external
    // to avoid guessing.
    if path_part.contains('?') {
        return ResolvedLink {
            kind: LinkKind::External,
            raw: raw.to_owned(),
        };
    }
    match percent_decode(path_part) {
        Some(decoded) if !decoded.is_empty() => ResolvedLink {
            kind: LinkKind::Local {
                relative: decoded,
                fragment,
            },
            raw: raw.to_owned(),
        },
        _ => ResolvedLink {
            kind: LinkKind::External,
            raw: raw.to_owned(),
        },
    }
}

fn is_valid_wiki_target(target: &str) -> bool {
    !target.is_empty()
        && !target.starts_with('/')
        && !target.contains('\0')
        && !target.split('/').any(|p| p == "..")
}

fn is_external(s: &str) -> bool {
    if s.starts_with("//") || s.starts_with('/') || s.starts_with('\\') {
        return true;
    }
    // Windows drive or UNC path.
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    // Any scheme-like prefix (http:, mailto:, file:, vault:, ...).
    if let Some(colon) = s.find(':') {
        let scheme = &s[..colon];
        if !scheme.is_empty()
            && scheme
                .chars()
                .enumerate()
                .all(|(i, c)| {
                    if i == 0 {
                        c.is_ascii_alphabetic()
                    } else {
                        c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
                    }
                })
        {
            return true;
        }
    }
    false
}

/// Decode `%XX` sequences as UTF-8. Invalid escapes are rejected rather
/// than silently replaced.
pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex(bytes[i + 1])?;
            let lo = hex(bytes[i + 2])?;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Resolve a vault-relative or document-relative link into a normalized
/// path relative to the vault root. Returns `None` if the path is absolute
/// or would escape the vault through `..`.
///
/// `base_dir` is the directory of the referring document, relative to the
/// vault root ("" for the root).
pub fn resolve_local_relative(base_dir: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() {
        return None;
    }
    let candidate = Path::new(relative);
    if candidate.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for comp in base_dir.components() {
        match comp {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    for comp in candidate.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.contains('\0') {
                    return None;
                }
                parts.push(s.into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut out = PathBuf::new();
    for p in parts {
        out.push(p);
    }
    Some(out)
}

/// Validate a wiki link target path (without the `.md` extension) and
/// propose the vault-relative Markdown path it refers to.
pub fn wiki_target_path(target: &str) -> Option<PathBuf> {
    let trimmed = target.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\\') {
        return None;
    }
    let with_ext = if trimmed.ends_with(".md") || trimmed.ends_with(".html") || trimmed.ends_with(".htm") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.md")
    };
    let path = Path::new(&with_ext);
    if path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(p) => clean.push(p),
            _ => return None,
        }
    }
    Some(clean)
}

/// Return the directory part (relative to vault root) of a document's
/// vault-relative path, using `/` separators for display.
pub fn vault_relative_dir(doc_relative: &Path) -> PathBuf {
    doc_relative
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// Classify a target that must be an openable local document: returns the
/// vault-relative path when the suffix allowlist accepts it.
pub fn doc_kind_for_vault_path(path: &Path) -> Option<DocumentKind> {
    classify_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_destinations() {
        assert_eq!(
            classify_link_destination("other.md").kind,
            LinkKind::Local {
                relative: "other.md".into(),
                fragment: None
            }
        );
        assert_eq!(
            classify_link_destination("folder/my%20note.md#top").kind,
            LinkKind::Local {
                relative: "folder/my note.md".into(),
                fragment: Some("top".into())
            }
        );
        assert!(matches!(
            classify_link_destination("#section").kind,
            LinkKind::Anchor { .. }
        ));
        for ext in [
            "https://example.com",
            "http://example.com/a.md",
            "mailto:a@b.c",
            "//example.com/a",
            "/etc/passwd",
            "file:///etc/passwd",
            "C:\\notes\\a.md",
            "javascript:alert(1)",
            "bad%ZZ.md",
        ] {
            assert!(
                matches!(classify_link_destination(ext).kind, LinkKind::External),
                "{ext}"
            );
        }
    }

    #[test]
    fn resolves_inside_vault_only() {
        assert_eq!(
            resolve_local_relative(Path::new("a/b"), "../c.md"),
            Some(PathBuf::from("a/c.md"))
        );
        assert_eq!(
            resolve_local_relative(Path::new("a"), "../../escape.md"),
            None
        );
        assert_eq!(
            resolve_local_relative(Path::new(""), "/etc/passwd"),
            None
        );
        assert_eq!(
            resolve_local_relative(Path::new(""), "folder/note.md").unwrap(),
            PathBuf::from("folder/note.md")
        );
    }

    #[test]
    fn wiki_paths() {
        assert_eq!(
            wiki_target_path("folder/Note"),
            Some(PathBuf::from("folder/Note.md"))
        );
        assert_eq!(
            wiki_target_path("Note.md"),
            Some(PathBuf::from("Note.md"))
        );
        assert_eq!(wiki_target_path("../Note"), None);
        assert_eq!(wiki_target_path("/Note"), None);
        assert_eq!(wiki_target_path("page.html"), Some(PathBuf::from("page.html")));
    }
}
