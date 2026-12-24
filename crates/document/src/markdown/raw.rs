//! Lightweight tree built from pulldown-cmark's offset event stream.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag};

use super::model::TableAlign;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawLinkType {
    Inline,
    Reference,
    Autolink,
    Email,
    Wiki { has_pothole: bool },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawTag {
    Paragraph,
    Heading(u8),
    BlockQuote,
    CodeBlock { fenced: bool, info: String },
    HtmlBlock,
    List { start: Option<u64> },
    Item,
    FootnoteDefinition(String),
    Table { aligns: Vec<TableAlign> },
    TableHead,
    TableRow,
    TableCell,
    Emphasis,
    Strong,
    Strikethrough,
    Other,
    Link {
        link_type: RawLinkType,
        dest: String,
        title: String,
    },
    Image {
        link_type: RawLinkType,
        dest: String,
        title: String,
    },
    MetadataBlock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawKind {
    Element {
        tag: RawTag,
        children: Vec<RawNode>,
    },
    Text(String),
    Code(String),
    Html(String),
    InlineHtml(String),
    InlineMath(String),
    DisplayMath(String),
    SoftBreak,
    HardBreak,
    Rule,
    TaskListMarker(bool),
    FootnoteReference(String),
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawNode {
    pub kind: RawKind,
    pub range: Range<usize>,
}

impl RawNode {
    pub fn tag(&self) -> Option<&RawTag> {
        match &self.kind {
            RawKind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn children(&self) -> &[RawNode] {
        match &self.kind {
            RawKind::Element { children, .. } => children,
            _ => &[],
        }
    }

    pub fn is_inline(&self) -> bool {
        match &self.kind {
            RawKind::Element { tag, .. } => matches!(
                tag,
                RawTag::Emphasis
                    | RawTag::Strong
                    | RawTag::Strikethrough
                    | RawTag::Other
                    | RawTag::Link { .. }
                    | RawTag::Image { .. }
            ),
            _ => true,
        }
    }

    pub fn is_block_container(&self) -> bool {
        match &self.kind {
            RawKind::Element { tag, .. } => matches!(
                tag,
                RawTag::Paragraph
                    | RawTag::Heading(_)
                    | RawTag::BlockQuote
                    | RawTag::CodeBlock { .. }
                    | RawTag::HtmlBlock
                    | RawTag::List { .. }
                    | RawTag::Item
                    | RawTag::FootnoteDefinition(_)
                    | RawTag::Table { .. }
                    | RawTag::TableHead
                    | RawTag::TableRow
                    | RawTag::TableCell
                    | RawTag::MetadataBlock
            ),
            RawKind::Rule | RawKind::Gap => true,
            _ => false,
        }
    }
}

pub fn parser_options() -> Options {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    options.insert(Options::ENABLE_WIKILINKS);
    options
}

pub fn build_raw_tree(source: &str) -> Vec<RawNode> {
    let mut roots: Vec<RawNode> = Vec::new();
    let mut stack: Vec<(RawTag, Range<usize>, Vec<RawNode>)> = Vec::new();

    for (event, range) in Parser::new_ext(source, parser_options()).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                let raw = convert_tag(&tag);
                stack.push((raw, range, Vec::new()));
            }
            Event::End(_end) => {
                if let Some((tag, range, children)) = stack.pop() {
                    let node = RawNode {
                        kind: RawKind::Element { tag, children },
                        range,
                    };
                    if let Some(parent) = stack.last_mut() {
                        parent.2.push(node);
                    } else {
                        roots.push(node);
                    }
                }
            }
            leaf => {
                let Some(kind) = convert_leaf(leaf) else {
                    continue;
                };
                let node = RawNode { kind, range };
                if let Some(parent) = stack.last_mut() {
                    parent.2.push(node);
                } else {
                    roots.push(node);
                }
            }
        }
    }
    // Maintain source order regardless of any odd nesting.
    roots.sort_by_key(|n| (n.range.start, n.range.end));
    roots
}

fn convert_link_type(link_type: LinkType) -> RawLinkType {
    match link_type {
        LinkType::Inline => RawLinkType::Inline,
        LinkType::Reference
        | LinkType::ReferenceUnknown
        | LinkType::Collapsed
        | LinkType::CollapsedUnknown
        | LinkType::Shortcut
        | LinkType::ShortcutUnknown => RawLinkType::Reference,
        LinkType::Autolink => RawLinkType::Autolink,
        LinkType::Email => RawLinkType::Email,
        LinkType::WikiLink { has_pothole } => RawLinkType::Wiki { has_pothole },
    }
}

fn convert_tag(tag: &Tag<'_>) -> RawTag {
    match tag {
        Tag::Paragraph => RawTag::Paragraph,
        Tag::Heading { level, .. } => RawTag::Heading(*level as u8),
        Tag::BlockQuote(_) => RawTag::BlockQuote,
        Tag::CodeBlock(kind) => match kind {
            CodeBlockKind::Fenced(info) => RawTag::CodeBlock {
                fenced: true,
                info: info.to_string(),
            },
            CodeBlockKind::Indented => RawTag::CodeBlock {
                fenced: false,
                info: String::new(),
            },
        },
        Tag::HtmlBlock => RawTag::HtmlBlock,
        Tag::List(start) => RawTag::List { start: *start },
        Tag::Item => RawTag::Item,
        Tag::FootnoteDefinition(label) => {
            RawTag::FootnoteDefinition(label.to_string())
        }
        Tag::Table(aligns) => RawTag::Table {
            aligns: aligns
                .iter()
                .map(|a| match a {
                    pulldown_cmark::Alignment::None => TableAlign::None,
                    pulldown_cmark::Alignment::Left => TableAlign::Left,
                    pulldown_cmark::Alignment::Center => TableAlign::Center,
                    pulldown_cmark::Alignment::Right => TableAlign::Right,
                })
                .collect(),
        },
        Tag::TableHead => RawTag::TableHead,
        Tag::TableRow => RawTag::TableRow,
        Tag::TableCell => RawTag::TableCell,
        Tag::Emphasis => RawTag::Emphasis,
        Tag::Strong => RawTag::Strong,
        Tag::Strikethrough => RawTag::Strikethrough,
        Tag::Link {
            link_type,
            dest_url,
            title,
            ..
        } => RawTag::Link {
            link_type: convert_link_type(*link_type),
            dest: dest_url.to_string(),
            title: title.to_string(),
        },
        Tag::Image {
            link_type,
            dest_url,
            title,
            ..
        } => RawTag::Image {
            link_type: convert_link_type(*link_type),
            dest: dest_url.to_string(),
            title: title.to_string(),
        },
        Tag::MetadataBlock(_) => RawTag::MetadataBlock,
        _ => RawTag::Other,
    }
}

fn convert_leaf(event: Event<'_>) -> Option<RawKind> {
    Some(match event {
        Event::Text(text) => RawKind::Text(text.into_string()),
        Event::Code(text) => RawKind::Code(text.into_string()),
        Event::Html(text) => RawKind::Html(text.into_string()),
        Event::InlineHtml(text) => RawKind::InlineHtml(text.into_string()),
        Event::InlineMath(text) => RawKind::InlineMath(text.into_string()),
        Event::DisplayMath(text) => RawKind::DisplayMath(text.into_string()),
        Event::SoftBreak => RawKind::SoftBreak,
        Event::HardBreak => RawKind::HardBreak,
        Event::Rule => RawKind::Rule,
        Event::TaskListMarker(checked) => RawKind::TaskListMarker(checked),
        Event::FootnoteReference(label) => {
            RawKind::FootnoteReference(label.into_string())
        }
        Event::Start(_) | Event::End(_) => return None,
    })
}
