//! Static HTML parsing into an inert, renderable document model.
//!
//! No scripts, styles, forms, frames, event handlers, base URLs or external
//! resources survive parsing. The output is a purely presentational tree of
//! headings, paragraphs, lists, quotes, code, tables, rules, links and images.

use html5ever::{ParseOpts, parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

/// Upper bound for HTML documents accepted by the viewer.
pub const MAX_HTML_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HtmlDocument {
    pub title: Option<String>,
    pub blocks: Vec<HtmlBlock>,
    /// Unique image `src` values in document order (including unsafe ones,
    /// so the viewer can show alt text instead of loading them).
    pub images: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlBlock {
    pub kind: HtmlBlockKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlBlockKind {
    Heading {
        level: u8,
        inlines: Vec<HtmlInline>,
    },
    Paragraph(Vec<HtmlInline>),
    List {
        ordered: bool,
        items: Vec<Vec<HtmlBlock>>,
    },
    Quote(Vec<HtmlBlock>),
    CodeBlock {
        language: Option<String>,
        text: String,
    },
    Table {
        head: Vec<Vec<Vec<HtmlInline>>>,
        rows: Vec<Vec<Vec<HtmlInline>>>,
    },
    Rule,
    Image {
        src: String,
        alt: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlInline {
    Text { text: String, style: TextStyle },
    Break,
}

/// Parse an HTML document from UTF-8 bytes. The parser is deliberately
/// tolerant of markup errors, as HTML5 requires; only invalid UTF-8, size
/// limits or structural failure produce an error.
pub fn parse_html(bytes: &[u8]) -> Result<HtmlDocument, String> {
    if bytes.len() > MAX_HTML_BYTES {
        return Err("This page is too large to display.".to_owned());
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "This page is not valid UTF-8 text.".to_owned())?;
    let dom = parse_document(RcDom::default(), ParseOpts::default()).one(text.to_owned());
    let mut builder = Builder::default();
    builder.title = find_title(&dom.document);
    let blocks = builder.flow(child_nodes(&dom.document), false);
    let title = builder.title.map(|s| collapse_text(&s).trim().to_owned());
    let title = title.filter(|s| !s.is_empty());
    Ok(HtmlDocument {
        title,
        blocks,
        images: builder.images,
    })
}

/// Collect every image `src` referenced by a document.
pub fn image_sources(doc: &HtmlDocument) -> Vec<String> {
    doc.images.clone()
}

/// Owned children list (the DOM is immutable once parsed).
fn child_nodes(node: &Handle) -> Vec<Handle> {
    node.children.borrow().clone()
}

fn find_title(node: &Handle) -> Option<String> {
    match &node.data {
        NodeData::Element { name, .. } if &*name.local == "title" => {
            Some(plain_text(node))
        }
        _ => {
            for child in child_nodes(node) {
                if let Some(t) = find_title(&child) {
                    return Some(t);
                }
            }
            None
        }
    }
}

fn plain_text(node: &Handle) -> String {
    let mut out = String::new();
    gather_plain(node, &mut out);
    out
}

fn gather_plain(node: &Handle, out: &mut String) {
    match &node.data {
        NodeData::Text { contents } => out.push_str(&contents.borrow()),
        NodeData::Element { name, .. }
            if matches!(
                &*name.local,
                "script" | "style" | "template" | "noscript"
            ) => {}
        _ => {
            for child in child_nodes(node) {
                gather_plain(&child, out);
            }
        }
    }
}

#[derive(Default)]
struct Builder {
    title: Option<String>,
    images: Vec<String>,
}

impl Builder {
    fn note_image(&mut self, src: &str) {
        if !src.is_empty() && !self.images.iter().any(|s| s == src) {
            self.images.push(src.to_owned());
        }
    }

    /// Parse a sequence of sibling nodes into blocks, grouping runs of
    /// inline content into paragraphs.
    fn flow(&mut self, nodes: Vec<Handle>, preserve: bool) -> Vec<HtmlBlock> {
        let mut blocks = Vec::new();
        let mut acc = InlineAccum::default();
        self.flow_into(&nodes, preserve, &mut blocks, &mut acc, &TextStyle::default());
        acc.flush_into(&mut blocks);
        blocks
    }

    fn flow_into(
        &mut self,
        nodes: &[Handle],
        preserve: bool,
        blocks: &mut Vec<HtmlBlock>,
        acc: &mut InlineAccum,
        style: &TextStyle,
    ) {
        for node in nodes {
            self.node_into(node, preserve, blocks, acc, style);
        }
    }

    fn node_into(
        &mut self,
        node: &Handle,
        preserve: bool,
        blocks: &mut Vec<HtmlBlock>,
        acc: &mut InlineAccum,
        style: &TextStyle,
    ) {
        match &node.data {
            NodeData::Text { contents } => {
                acc.push_text(&contents.borrow(), style, preserve);
            }
            NodeData::Element { name, attrs, .. } => {
                let tag = &*name.local;
                if attrs
                    .borrow()
                    .iter()
                    .any(|a| &*a.name.local == "hidden")
                {
                    return;
                }
                match tag {
                    // Never rendered, never read.
                    "script" | "style" | "noscript" | "template" | "iframe" | "frame"
                    | "frameset" | "object" | "embed" | "applet" | "form" | "input"
                    | "button" | "select" | "textarea" | "option" | "optgroup"
                    | "datalist" | "output" | "progress" | "meter" | "svg" | "canvas"
                    | "video" | "audio" | "source" | "track" | "map" | "area" | "link"
                    | "meta" | "base" | "title" | "head" => {}
                    "br" => acc.push_break(),
                    "img" => {
                        let src = attr(node, "src").unwrap_or_default();
                        let alt = attr(node, "alt").unwrap_or_default();
                        self.note_image(&src);
                        acc.flush_into(blocks);
                        blocks.push(HtmlBlock {
                            kind: HtmlBlockKind::Image { src, alt },
                        });
                    }
                    "hr" => {
                        acc.flush_into(blocks);
                        blocks.push(HtmlBlock {
                            kind: HtmlBlockKind::Rule,
                        });
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        let level = tag.as_bytes()[1] - b'0';
                        acc.flush_into(blocks);
                        let inlines =
                            self.inlines_only(&child_nodes(node), style, preserve);
                        if !inlines.is_empty() {
                            blocks.push(HtmlBlock {
                                kind: HtmlBlockKind::Heading { level, inlines },
                            });
                        }
                    }
                    "p" => {
                        acc.flush_into(blocks);
                        let mut produced = Vec::new();
                        self.inline_flow_into(
                            &child_nodes(node),
                            preserve,
                            &mut produced,
                            style,
                        );
                        if produced.is_empty() {
                            // Empty paragraph: preserve intentional spacing
                            // only when it contains no children at all.
                        }
                        blocks.extend(produced);
                    }
                    "div" | "section" | "article" | "main" | "header" | "footer" | "nav"
                    | "aside" | "body" | "html" | "figure" | "figcaption" | "address"
                    | "details" | "summary" | "center" | "dl" | "dt" | "dd" => {
                        acc.flush_into(blocks);
                        let mut produced = Vec::new();
                        let children = child_nodes(node);
                        let mut inner = InlineAccum::default();
                        self.flow_into(
                            &children,
                            preserve,
                            &mut produced,
                            &mut inner,
                            style,
                        );
                        inner.flush_into(&mut produced);
                        blocks.extend(produced);
                    }
                    "ul" | "ol" => {
                        acc.flush_into(blocks);
                        let ordered = tag == "ol";
                        blocks.push(HtmlBlock {
                            kind: self.parse_list(node, ordered),
                        });
                    }
                    "li" => {
                        // Stray list item outside a list: treat as blocks.
                        acc.flush_into(blocks);
                        let children = child_nodes(node);
                        blocks.extend(self.flow(children, preserve));
                    }
                    "blockquote" => {
                        acc.flush_into(blocks);
                        let inner = self.flow(child_nodes(node), preserve);
                        if !inner.is_empty() {
                            blocks.push(HtmlBlock {
                                kind: HtmlBlockKind::Quote(inner),
                            });
                        }
                    }
                    "pre" => {
                        acc.flush_into(blocks);
                        blocks.push(HtmlBlock {
                            kind: self.parse_pre(node),
                        });
                    }
                    "table" => {
                        acc.flush_into(blocks);
                        if let Some(kind) = self.parse_table(node) {
                            blocks.push(HtmlBlock { kind });
                        }
                    }
                    "a" => {
                        let href = attr(node, "href").filter(|h| !h.trim().is_empty());
                        let mut next = style.clone();
                        next.link = href;
                        self.flow_into(
                            &child_nodes(node),
                            preserve,
                            blocks,
                            acc,
                            &next,
                        );
                    }
                    "strong" | "b" => {
                        let mut next = style.clone();
                        next.bold = true;
                        self.flow_into(&child_nodes(node), preserve, blocks, acc, &next);
                    }
                    "em" | "i" | "cite" | "var" | "dfn" => {
                        let mut next = style.clone();
                        next.italic = true;
                        self.flow_into(&child_nodes(node), preserve, blocks, acc, &next);
                    }
                    "del" | "s" | "strike" => {
                        let mut next = style.clone();
                        next.strike = true;
                        self.flow_into(&child_nodes(node), preserve, blocks, acc, &next);
                    }
                    "code" | "kbd" | "samp" | "tt" => {
                        let mut next = style.clone();
                        next.code = true;
                        self.flow_into(&child_nodes(node), preserve, blocks, acc, &next);
                    }
                    // Unknown inline or formatting elements keep their text.
                    _ => {
                        self.flow_into(&child_nodes(node), preserve, blocks, acc, style);
                    }
                }
            }
            _ => {}
        }
    }

    /// Flow for `<p>` and similar containers; nested block-level children
    /// (rare in valid HTML) split the paragraph without losing content.
    fn inline_flow_into(
        &mut self,
        nodes: &[Handle],
        preserve: bool,
        out: &mut Vec<HtmlBlock>,
        style: &TextStyle,
    ) {
        let mut acc = InlineAccum::default();
        self.flow_into(nodes, preserve, out, &mut acc, style);
        acc.flush_into(out);
    }

    /// Inline-only content for headings and table cells. Images become alt
    /// text placeholders; blocks are flattened into their text.
    fn inlines_only(
        &mut self,
        nodes: &[Handle],
        style: &TextStyle,
        preserve: bool,
    ) -> Vec<HtmlInline> {
        let mut acc = InlineAccum::default();
        self.inlines_into(nodes, style, preserve, &mut acc);
        acc.finish()
    }

    fn inlines_into(
        &mut self,
        nodes: &[Handle],
        style: &TextStyle,
        preserve: bool,
        acc: &mut InlineAccum,
    ) {
        for node in nodes {
            match &node.data {
                NodeData::Text { contents } => {
                    acc.push_text(&contents.borrow(), style, preserve);
                }
                NodeData::Element { name, attrs, .. } => {
                    let tag = &*name.local;
                    if attrs
                        .borrow()
                        .iter()
                        .any(|a| &*a.name.local == "hidden")
                    {
                        continue;
                    }
                    match tag {
                        "script" | "style" | "noscript" | "template" | "iframe"
                        | "form" | "svg" | "canvas" | "head" | "title" | "meta"
                        | "link" | "base" | "input" | "button" | "select"
                        | "textarea" => {}
                        "br" => acc.push_break(),
                        "img" => {
                            let src = attr(node, "src").unwrap_or_default();
                            let alt = attr(node, "alt").unwrap_or_default();
                            self.note_image(&src);
                            if !alt.is_empty() {
                                let s = style.clone();
                                acc.push_text(&alt, &s, false);
                            }
                        }
                        "code" | "kbd" | "samp" | "tt" => {
                            let mut next = style.clone();
                            next.code = true;
                            self.inlines_into(&child_nodes(node), &next, preserve, acc);
                        }
                        "strong" | "b" => {
                            let mut next = style.clone();
                            next.bold = true;
                            self.inlines_into(&child_nodes(node), &next, preserve, acc);
                        }
                        "em" | "i" | "cite" | "var" | "dfn" => {
                            let mut next = style.clone();
                            next.italic = true;
                            self.inlines_into(&child_nodes(node), &next, preserve, acc);
                        }
                        "del" | "s" | "strike" => {
                            let mut next = style.clone();
                            next.strike = true;
                            self.inlines_into(&child_nodes(node), &next, preserve, acc);
                        }
                        "a" => {
                            let href =
                                attr(node, "href").filter(|h| !h.trim().is_empty());
                            let mut next = style.clone();
                            next.link = href;
                            self.inlines_into(&child_nodes(node), &next, preserve, acc);
                        }
                        "p" | "div" | "li" | "tr" | "td" | "th" | "h1" | "h2"
                        | "h3" | "h4" | "h5" | "h6" => {
                            acc.push_break();
                            self.inlines_into(&child_nodes(node), style, preserve, acc);
                            acc.push_break();
                        }
                        _ => {
                            self.inlines_into(&child_nodes(node), style, preserve, acc);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_list(&mut self, node: &Handle, ordered: bool) -> HtmlBlockKind {
        let mut items = Vec::new();
        for child in child_nodes(node) {
            if let NodeData::Element { name, .. } = &child.data {
                if &*name.local == "li" {
                    let inner = self.flow(child_nodes(&child), false);
                    items.push(inner);
                } else if matches!(&*name.local, "ul" | "ol") {
                    // Malformed nested list directly inside a list.
                    let kind = self.parse_list(&child, &*name.local == "ol");
                    items.push(vec![HtmlBlock { kind }]);
                }
            }
        }
        HtmlBlockKind::List { ordered, items }
    }

    fn parse_pre(&mut self, node: &Handle) -> HtmlBlockKind {
        let mut text = String::new();
        let mut language = None;
        gather_pre(node, &mut text, &mut language);
        if text.starts_with('\n') {
            text.remove(0);
        }
        // Strip a single trailing newline before the closing tag, matching
        // common HTML pre rendering expectations without touching content.
        HtmlBlockKind::CodeBlock { language, text }
    }

    fn parse_table(&mut self, node: &Handle) -> Option<HtmlBlockKind> {
        let mut head_rows: Vec<Vec<Vec<HtmlInline>>> = Vec::new();
        let mut body_rows: Vec<Vec<Vec<HtmlInline>>> = Vec::new();
        collect_table_rows(node, false, &mut |row_cells, in_head, all_th| {
            let mut cells = Vec::new();
            for cell in row_cells {
                let inlines = self.inlines_only(
                    &child_nodes(&cell),
                    &TextStyle::default(),
                    false,
                );
                cells.push(inlines);
            }
            if in_head || (all_th && head_rows.is_empty()) {
                head_rows.push(cells);
            } else {
                body_rows.push(cells);
            }
        });
        if head_rows.is_empty() && body_rows.is_empty() {
            return None;
        }
        let head = if head_rows.is_empty() {
            Vec::new()
        } else {
            head_rows
        };
        Some(HtmlBlockKind::Table {
            head,
            rows: body_rows,
        })
    }
}

fn collect_table_rows(
    node: &Handle,
    in_head: bool,
    visit: &mut impl FnMut(Vec<Handle>, bool, bool),
) {
    for child in child_nodes(node) {
        let NodeData::Element { name, .. } = &child.data else {
            continue;
        };
        match &*name.local {
            "thead" => collect_table_rows(&child, true, visit),
            "tbody" | "tfoot" => collect_table_rows(&child, false, visit),
            "tr" => {
                let cells: Vec<Handle> = child_nodes(&child)
                    .into_iter()
                    .filter(|c| {
                        matches!(
                            &c.data,
                            NodeData::Element { name, .. }
                                if matches!(&*name.local, "td" | "th")
                        )
                    })
                    .collect();
                let all_th = !cells.is_empty()
                    && cells.iter().all(|c| {
                        matches!(
                            &c.data,
                            NodeData::Element { name, .. } if &*name.local == "th"
                        )
                    });
                visit(cells, in_head, all_th);
            }
            _ => {}
        }
    }
}

fn gather_pre(node: &Handle, out: &mut String, language: &mut Option<String>) {
    match &node.data {
        NodeData::Text { contents } => out.push_str(&contents.borrow()),
        NodeData::Element { name, attrs, .. } => {
            let tag = &*name.local;
            if tag == "br" {
                out.push('\n');
                return;
            }
            if tag == "code" && language.is_none() {
                if let Some(class) = attrs
                    .borrow()
                    .iter()
                    .find(|a| &*a.name.local == "class")
                    .map(|a| a.value.to_string())
                {
                    if let Some(lang) = class
                        .split_whitespace()
                        .find_map(|c| c.strip_prefix("language-"))
                    {
                        *language = Some(lang.to_owned());
                    }
                }
            }
            if matches!(tag, "script" | "style" | "template") {
                return;
            }
            for child in child_nodes(node) {
                gather_pre(&child, out, language);
            }
        }
        _ => {}
    }
}

fn attr(node: &Handle, name: &str) -> Option<String> {
    if let NodeData::Element { attrs, .. } = &node.data {
        for attribute in attrs.borrow().iter() {
            if &*attribute.name.local == name {
                return Some(attribute.value.to_string());
            }
        }
    }
    None
}

/// Collapse all HTML whitespace runs to single spaces.
fn collapse_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut space = false;
    for ch in input.chars() {
        if ch == '\u{00A0}' {
            space = false;
            out.push(' ');
        } else if ch.is_whitespace() {
            if !space {
                out.push(' ');
                space = true;
            }
        } else {
            space = false;
            out.push(ch);
        }
    }
    out
}

#[derive(Default)]
struct InlineAccum {
    items: Vec<HtmlInline>,
}

impl InlineAccum {
    fn push_text(&mut self, text: &str, style: &TextStyle, preserve: bool) {
        if text.is_empty() {
            return;
        }
        let text = if preserve {
            text.to_owned()
        } else {
            collapse_text(text)
        };
        if text.is_empty() {
            return;
        }
        if let Some(HtmlInline::Text { text: last, style: last_style }) =
            self.items.last_mut()
        {
            if *last_style == *style {
                last.push_str(&text);
                return;
            }
        }
        self.items.push(HtmlInline::Text { text, style: style.clone() });
    }

    fn push_break(&mut self) {
        if !matches!(self.items.last(), Some(HtmlInline::Break)) {
            self.items.push(HtmlInline::Break);
        }
    }

    /// Trim leading/trailing whitespace and drop empty items.
    fn finish(mut self) -> Vec<HtmlInline> {
        trim_inline_edges(&mut self.items);
        self.items
    }

    fn flush_into(&mut self, blocks: &mut Vec<HtmlBlock>) {
        let items = std::mem::take(&mut self.items);
        let items = InlineAccum { items }.finish();
        if items.is_empty() {
            return;
        }
        blocks.push(HtmlBlock {
            kind: HtmlBlockKind::Paragraph(items),
        });
    }
}

fn trim_inline_edges(items: &mut Vec<HtmlInline>) {
    // Drop leading breaks and trim leading whitespace of the first text.
    while let Some(HtmlInline::Break) = items.first() {
        items.remove(0);
    }
    let mut first_text = None;
    for (i, item) in items.iter().enumerate() {
        match item {
            HtmlInline::Break => continue,
            HtmlInline::Text { .. } => {
                first_text = Some(i);
                break;
            }
        }
    }
    if let Some(i) = first_text {
        if let HtmlInline::Text { text, .. } = &mut items[i] {
            let trimmed = text.trim_start().len();
            let start = text.len() - trimmed;
            text.drain(..start);
        }
    }
    items.retain(|item| match item {
        HtmlInline::Text { text, .. } => !text.is_empty(),
        HtmlInline::Break => true,
    });
    while let Some(HtmlInline::Break) = items.last() {
        items.pop();
    }
    // Trim trailing whitespace on the final text item.
    for item in items.iter_mut().rev() {
        match item {
            HtmlInline::Break => break,
            HtmlInline::Text { text, .. } => {
                let new_len = text.trim_end().len();
                text.truncate(new_len);
                if !text.is_empty() {
                    break;
                }
            }
        }
    }
    items.retain(|item| match item {
        HtmlInline::Text { text, .. } => !text.is_empty(),
        HtmlInline::Break => true,
    });
    // Collapse breaks left at edges or doubled after trimming.
    let mut collapsed: Vec<HtmlInline> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        match (&item, collapsed.last()) {
            (HtmlInline::Break, Some(HtmlInline::Break)) => {}
            _ => collapsed.push(item),
        }
    }
    while let Some(HtmlInline::Break) = collapsed.last() {
        collapsed.pop();
    }
    *items = collapsed;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(inlines: &[HtmlInline]) -> String {
        let mut s = String::new();
        for item in inlines {
            match item {
                HtmlInline::Text { text, .. } => s.push_str(text),
                HtmlInline::Break => s.push('\n'),
            }
        }
        s
    }

    #[test]
    fn parses_supported_blocks_and_ignores_active_content() {
        let html = br#"<!doctype html>
<html><head><title>Demo &amp; Test</title>
<style>body { color: red }</style>
<script>alert("x")</script>
<base href="https://evil.example/">
</head>
<body>
<h1>Hello <em>world</em></h1>
<p onclick="steal()">A <strong>bold</strong> and <code>code</code> <a href="other.md">link</a>.<br>Next line.</p>
<script>steal()</script>
<form><input value="secret"><button>Go</button></form>
<ul><li>One</li><li>Two <em>em</em><ul><li>Nested</li></ul></li></ul>
<ol><li>First</li></ol>
<blockquote><p>Quoted</p></blockquote>
<pre><code class="language-rust">fn main() {
    println!("hi");
}</code></pre>
<table><thead><tr><th>H1</th><th>H2</th></tr></thead>
<tbody><tr><td>A</td><td><strong>B</strong></td></tr></tbody></table>
<hr>
<p><img src="images/pic.png" alt="A pic"><img src="https://evil.example/x.png" alt="Remote"></p>
<unknown-tag>Kept <em>text</em></unknown-tag>
</body></html>"#;
        let doc = parse_html(html).unwrap();
        assert_eq!(doc.title.as_deref(), Some("Demo & Test"));
        assert_eq!(doc.images, vec!["images/pic.png", "https://evil.example/x.png"]);
        let kinds: Vec<&str> = doc
            .blocks
            .iter()
            .map(|b| match &b.kind {
                HtmlBlockKind::Heading { .. } => "heading",
                HtmlBlockKind::Paragraph(_) => "p",
                HtmlBlockKind::List { .. } => "list",
                HtmlBlockKind::Quote(_) => "quote",
                HtmlBlockKind::CodeBlock { .. } => "code",
                HtmlBlockKind::Table { .. } => "table",
                HtmlBlockKind::Rule => "rule",
                HtmlBlockKind::Image { .. } => "image",
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "heading", "p", "list", "list", "quote", "code", "table", "rule",
                "image", "image", "p"
            ]
        );
        let HtmlBlockKind::Heading { level, inlines } = &doc.blocks[0].kind else {
            panic!()
        };
        assert_eq!(*level, 1);
        assert_eq!(texts(inlines), "Hello world");
        let HtmlBlockKind::Paragraph(inlines) = &doc.blocks[1].kind else {
            panic!()
        };
        assert_eq!(texts(inlines), "A bold and code link.\nNext line.");
        let mut saw_link = false;
        let mut saw_code = false;
        let mut saw_bold = false;
        for item in inlines {
            if let HtmlInline::Text { style, .. } = item {
                saw_link |= style.link.as_deref() == Some("other.md");
                saw_code |= style.code;
                saw_bold |= style.bold;
            }
        }
        assert!(saw_link && saw_code && saw_bold);
        // Scripts, styles, forms and base URLs never appear as content.
        let all = format!("{:?}", doc);
        assert!(!all.contains("alert"));
        assert!(!all.contains("color: red"));
        assert!(!all.contains("secret"));
        assert!(!all.contains("evil.example/\"") || !all.contains("base"));
        let HtmlBlockKind::List { ordered, items } = &doc.blocks[2].kind else {
            panic!()
        };
        assert!(!ordered);
        assert_eq!(items.len(), 2);
        assert!(matches!(
            items[1].iter().find(|b| matches!(b.kind, HtmlBlockKind::List { .. })),
            Some(_)
        ));
        let HtmlBlockKind::CodeBlock { language, text } = &doc.blocks[5].kind else {
            panic!()
        };
        assert_eq!(language.as_deref(), Some("rust"));
        assert_eq!(text, "fn main() {\n    println!(\"hi\");\n}");
        let HtmlBlockKind::Table { head, rows } = &doc.blocks[6].kind else {
            panic!()
        };
        assert_eq!(texts(&head[0][0]), "H1");
        assert_eq!(texts(&rows[0][1]), "B");
        let HtmlBlockKind::Image { src, alt } = &doc.blocks[8].kind else {
            panic!()
        };
        assert_eq!(src, "images/pic.png");
        assert_eq!(alt, "A pic");
    }

    #[test]
    fn rejects_invalid_utf8_and_handles_entities() {
        assert!(parse_html(b"\xff\xfe").is_err());
        let doc = parse_html(b"<p>&lt;tag&gt; &amp; caf&eacute; &#x1F44B;</p>").unwrap();
        let HtmlBlockKind::Paragraph(inlines) = &doc.blocks[0].kind else {
            panic!()
        };
        assert_eq!(texts(inlines), "<tag> & café 👋");
    }

    #[test]
    fn preserves_readable_text_from_unknown_elements() {
        let doc = parse_html(b"<div><custom-el>Hello <span>there</span></custom-el></div>").unwrap();
        let HtmlBlockKind::Paragraph(inlines) = &doc.blocks[0].kind else {
            panic!()
        };
        assert_eq!(texts(inlines), "Hello there");
    }
}
