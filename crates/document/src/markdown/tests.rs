use super::*;

fn fixture() -> String {
    let bytes = include_bytes!("../../tests/fixtures/m1.md");
    String::from_utf8(bytes.to_vec()).expect("fixture is UTF-8")
}

#[test]
fn parses_fixture_blocks_and_ranges() {
    let source = fixture();
    let doc = parse_markdown(&source);
    assert_eq!(doc.line_ending, LineEnding::CrLf);
    for (i, block) in doc.blocks.iter().enumerate() {
        let text = &source[block.range.clone()];
        println!(
            "block {i}: {:?} range={:?} quote={} list={:?} marker={:?} |{}|",
            std::mem::discriminant(&block.kind),
            block.range,
            block.quote_depth,
            block.list,
            block.marker.as_ref().map(|m| m.kind),
            text.chars().take(50).collect::<String>().replace('\r', "\\r").replace('\n', "\\n")
        );
    }
    // Frontmatter first
    assert!(matches!(doc.blocks[0].kind, BlockKind::Frontmatter));
    // Find repeated paragraphs
    let paras: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.kind {
            BlockKind::Paragraph { content, .. } => Some(content),
            _ => None,
        })
        .collect();
    let repeated: Vec<_> = paras
        .iter()
        .filter(|c| c.text == "Repeat me — bold stays!")
        .collect();
    assert_eq!(repeated.len(), 2, "fixture has two identical paragraphs");
    assert_ne!(
        repeated[0].source_range, repeated[1].source_range,
        "identical text must map to distinct source ranges"
    );
    // Bold span
    let first = repeated[0];
    let bold = first
        .spans
        .iter()
        .find(|s| s.style.bold)
        .expect("bold span");
    assert_eq!(&first.text[bold.disp.clone()], "bold");
    assert_eq!(&source[bold.outer_src.clone()], "bold");
    let strong = first
        .formats
        .iter()
        .find(|f| f.kind == FormatKind::Strong)
        .expect("strong format");
    assert_eq!(&source[strong.outer_src.clone()], "**bold**");
    let del = first.deletion_ranges(bold.disp.clone());
    assert_eq!(
        del.iter().map(|r| &source[r.clone()]).collect::<Vec<_>>(),
        vec!["**bold**"]
    );
    // Task item
    let task = doc
        .blocks
        .iter()
        .find(|b| {
            b.marker
                .as_ref()
                .is_some_and(|m| m.kind == ListMarkerKind::Task && !m.checked)
        })
        .expect("unchecked task block");
    let marker = task.marker.as_ref().unwrap();
    let task_range = marker.task_range.clone().expect("task range");
    assert_eq!(&source[task_range], "[ ]");
    assert_eq!(&source[marker.token_range.clone()], "-");
    match &task.kind {
        BlockKind::Paragraph { content, .. } => {
            assert_eq!(content.text, "Open task item");
        }
        other => panic!("unexpected task block: {other:?}"),
    }
    // Table
    let table = doc
        .blocks
        .iter()
        .find_map(|b| match &b.kind {
            BlockKind::Table(t) => Some(t),
            _ => None,
        })
        .expect("table block");
    assert_eq!(table.alignments.len(), 3);
    assert_eq!(table.head.cells.len(), 3);
    assert_eq!(table.rows.len(), 2);
    let escaped = &table.rows[0].cells[0];
    assert_eq!(escaped.content.text, "alpha | beta");
    // The pipe and backslash delete together.
    let pipe_ranges = escaped.content.deletion_ranges(6..7);
    assert_eq!(pipe_ranges.len(), 1);
    assert_eq!(&source[pipe_ranges[0].clone()], "\\|");
    // Non-ASCII mapped correctly
    let unicode = paras
        .iter()
        .find(|c| c.text.contains("naïve"))
        .expect("unicode paragraph");
    let emoji_disp = unicode.text.find('👋').unwrap();
    let cell = unicode.cell_at_disp(emoji_disp).unwrap();
    assert_eq!(&source[cell.src.clone()], "👋");
    let zwj = unicode.cell_at_disp(emoji_disp + '👋'.len_utf8()).unwrap();
    assert_eq!(&source[zwj.src.clone()], "\u{1f3fd}");
    // Opaque constructs
    let kinds: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.kind {
            BlockKind::Opaque { kind } => Some(*kind),
            _ => None,
        })
        .collect();
    assert!(kinds.contains(&OpaqueKind::HtmlBlock));
    assert!(kinds.contains(&OpaqueKind::Footnote));
    // Soft break
    let final_para = paras
        .iter()
        .find(|c| c.text.contains("Final paragraph"))
        .expect("final paragraph");
    assert!(final_para.text.contains("soft line break"));
    let soft = final_para
        .spans
        .iter()
        .find(|s| matches!(s.kind, SpanKind::SoftBreak))
        .expect("softbreak span");
    assert_eq!(&final_para.text[soft.disp.clone()], " ");
    assert_eq!(&source[soft.outer_src.clone()], "\r\n");
}

mod edits {
    use super::*;
    use crate::markdown::doc::MarkdownDocument;
    use crate::markdown::ops::{
        InlineFormat, ListKind, Ops, rich_delete_backward, rich_delete_forward,
        rich_enter, rich_insert, rich_toggle_inline, rich_toggle_list, rich_toggle_quote,
        rich_toggle_task, source_backspace, source_enter, source_insert,
    };
    use crate::markdown::selection::RichSelection;

    fn fixture_doc() -> (String, MarkdownDocument) {
        let source = fixture();
        let doc = MarkdownDocument::from_bytes(source.as_bytes()).unwrap();
        (source, doc)
    }

    fn apply(doc: &mut MarkdownDocument, tx: EditTransaction, before: (usize, usize)) {
        doc.apply_transaction(tx, before).unwrap();
    }

    fn caret_sel(
        parsed: &ParsedDoc,
        anchor: RichPoint,
        head: RichPoint,
    ) -> (usize, usize) {
        parsed.source_selection_for_rich(RichSelection { anchor, head })
    }

    #[test]
    fn change_second_repeated_paragraph_exact_bytes() {
        let (source, mut doc) = fixture_doc();
        let parsed = doc.parsed().clone();
        let repeated: Vec<usize> = parsed
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match &b.kind {
                BlockKind::Paragraph { content, .. }
                    if content.text == "Repeat me — bold stays!" =>
                {
                    Some(i)
                }
                _ => None,
            })
            .collect();
        assert_eq!(repeated.len(), 2);
        let second = repeated[1];
        let point = RichPoint::new(second, "Repeat".len());
        let sel = caret_sel(&parsed, point, point);
        assert_eq!(sel.0, sel.1);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_insert(&ops, sel.0, sel.1, " again", None).unwrap();
        let insert_pos = sel.0;
        // Expected: insert only into the second identical paragraph.
        let mut expected = source.clone();
        expected.insert_str(insert_pos, " again");
        let before = doc.snapshot();
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), expected, "only second paragraph changed");
        // First repeated paragraph untouched
        let first_range = parsed.blocks[repeated[0]].range.clone();
        assert_eq!(
            &doc.source()[first_range.clone()],
            &source[first_range]
        );
        // New parsed text
        let new_parsed = doc.parsed();
        let texts: Vec<&str> = new_parsed
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::Paragraph { content, .. } => Some(content.text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.iter().filter(|t| **t == "Repeat again me — bold stays!").count(), 1);
        assert_eq!(texts.iter().filter(|t| **t == "Repeat me — bold stays!").count(), 1);
        // Undo restores exact bytes, redo reapplies.
        doc.undo().unwrap();
        assert_eq!(doc.source(), before.source.as_ref());
        doc.redo().unwrap();
        assert_eq!(doc.source(), expected);

        let _ = Ops::new(doc.source(), doc.parsed());
    }

    #[test]
    fn toggle_task_exact_bytes_and_undo() {
        let (source, mut doc) = fixture_doc();
        let parsed = doc.parsed().clone();
        let (task_idx, task_range) = parsed
            .blocks
            .iter()
            .enumerate()
            .find_map(|(i, b)| {
                let m = b.marker.as_ref()?;
                (m.kind == ListMarkerKind::Task && !m.checked)
                    .then(|| (i, m.task_range.clone().unwrap()))
            })
            .unwrap();
        assert_eq!(&source[task_range.clone()], "[ ]");
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_task(&ops, task_idx).unwrap();
        let mut expected = source.clone();
        expected.replace_range(task_range.clone(), "[x]");
        apply(&mut doc, tx, (0, 0));
        assert_eq!(doc.source(), expected);
        // Toggle back
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_task(&ops, task_idx).unwrap();
        apply(&mut doc, tx, (0, 0));
        assert_eq!(doc.source(), source);
    }

    #[test]
    fn edit_table_cell_without_reformatting() {
        let (source, mut doc) = fixture_doc();
        let parsed = doc.parsed().clone();
        let table_idx = parsed
            .blocks
            .iter()
            .position(|b| matches!(b.kind, BlockKind::Table(_)))
            .unwrap();
        let table = match &parsed.blocks[table_idx].kind {
            BlockKind::Table(t) => t.clone(),
            _ => unreachable!(),
        };
        // Cell row 1 col 0: "alpha | beta"
        let cell = table.cell(1, 0).unwrap();
        assert_eq!(cell.content.text, "alpha | beta");
        let point = RichPoint::cell(table_idx, 1, 0, cell.content.text.len());
        let sel = caret_sel(&parsed, point, point);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_insert(&ops, sel.0, sel.1, "!", None).unwrap();
        let mut expected = source.clone();
        expected.insert_str(sel.0, "!");
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), expected, "only cell content changes");

        // Typing a pipe in a cell is escaped so the table structure holds.
        let parsed = doc.parsed().clone();
        let table = match &parsed.blocks[table_idx].kind {
            BlockKind::Table(t) => t.clone(),
            _ => unreachable!(),
        };
        let cell = table.cell(2, 2).unwrap();
        assert_eq!(cell.content.text, "plain");
        let point = RichPoint::cell(table_idx, 2, 2, cell.content.text.len());
        let sel = caret_sel(&parsed, point, point);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_insert(&ops, sel.0, sel.1, " |", None).unwrap();
        let mut expected = doc.source().to_owned();
        expected.insert_str(sel.0, " \\|");
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), expected);
        let parsed = doc.parsed();
        let table_after = match &parsed.blocks[table_idx].kind {
            BlockKind::Table(t) => t,
            _ => unreachable!(),
        };
        assert_eq!(table_after.cell(2, 2).unwrap().content.text, "plain |");
        assert_eq!(table_after.head.cells.len(), 3);
        assert_eq!(table_after.rows.len(), 2);
        // Undo both edits -> exact original bytes.
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(doc.source(), source);
    }

    #[test]
    fn undo_redo_sequence_shared_between_edits() {
        let (source, mut doc) = fixture_doc();
        let parsed = doc.parsed().clone();
        let repeated: Vec<usize> = parsed
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match &b.kind {
                BlockKind::Paragraph { content, .. }
                    if content.text == "Repeat me — bold stays!" =>
                {
                    Some(i)
                }
                _ => None,
            })
            .collect();
        let p = RichPoint::new(repeated[1], 6);
        let sel = caret_sel(&parsed, p, p);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_insert(&ops, sel.0, sel.1, " again", None).unwrap();
        apply(&mut doc, tx, sel);
        let after1 = doc.source().to_owned();

        let parsed = doc.parsed().clone();
        let task_idx = parsed
            .blocks
            .iter()
            .position(|b| {
                b.marker
                    .as_ref()
                    .is_some_and(|m| m.kind == ListMarkerKind::Task && !m.checked)
            })
            .unwrap();
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_task(&ops, task_idx).unwrap();
        apply(&mut doc, tx, (0, 0));
        let after2 = doc.source().to_owned();

        let parsed = doc.parsed().clone();
        let table_idx = parsed
            .blocks
            .iter()
            .position(|b| matches!(b.kind, BlockKind::Table(_)))
            .unwrap();
        let table = match &parsed.blocks[table_idx].kind {
            BlockKind::Table(t) => t.clone(),
            _ => unreachable!(),
        };
        let cell = table.cell(1, 0).unwrap();
        let point = RichPoint::cell(table_idx, 1, 0, cell.content.text.len());
        let sel = caret_sel(&parsed, point, point);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_insert(&ops, sel.0, sel.1, "!", None).unwrap();
        apply(&mut doc, tx, sel);
        let after3 = doc.source().to_owned();

        doc.undo().unwrap();
        assert_eq!(doc.source(), after2);
        doc.undo().unwrap();
        assert_eq!(doc.source(), after1);
        doc.undo().unwrap();
        assert_eq!(doc.source(), source);
        doc.redo().unwrap();
        assert_eq!(doc.source(), after1);
        doc.redo().unwrap();
        assert_eq!(doc.source(), after2);
        doc.redo().unwrap();
        assert_eq!(doc.source(), after3);
    }

    #[test]
    fn selection_across_styled_runs_maps_and_deletes() {
        let source = "Repeat me — **bold** stays!".to_owned();
        let doc = MarkdownDocument::from_source(source.clone(), false);
        let parsed = doc.parsed().clone();
        let block = 0usize;
        let content = parsed.blocks[block].as_paragraph().unwrap();
        assert_eq!(content.text, "Repeat me — bold stays!");
        // Select "old st" across the bold boundary: inside bold then plain.
        let bold_start = content.text.find("bold").unwrap();
        let sel_disp = (bold_start + 1)..(content.text.find("stays").unwrap() + 2);
        assert_eq!(&content.text[sel_disp.clone()], "old st");
        let (a, b) = (
            RichPoint::new(block, sel_disp.start),
            RichPoint::new(block, sel_disp.end),
        );
        let src_sel = caret_sel(&parsed, a, b);
        // Source selection starts at 'o' and ends after 't'; the hidden
        // closing delimiter between the runs is included in the contiguous
        // source range used for copy/switch-to-source.
        assert_eq!(&source[src_sel.0..src_sel.1], "old** st");
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_delete_backward(&ops, src_sel.0, src_sel.1).unwrap();
        let mut doc2 = doc.clone();
        apply(&mut doc2, tx, src_sel);
        assert_eq!(
            doc2.source(),
            "Repeat me — **b**ays!",
            "remaining bold stays formatted, other bytes untouched"
        );
    }

    #[test]
    fn bold_toggle_wrap_and_unwrap() {
        let source = "Repeat me — **bold** stays!".to_owned();
        let mut doc = MarkdownDocument::from_source(source.clone(), false);
        let parsed = doc.parsed().clone();
        let content = parsed.blocks[0].as_paragraph().unwrap();
        let start = content.text.find("stays").unwrap();
        let end = start + "stays".len();
        let a = RichPoint::new(0, start);
        let b = RichPoint::new(0, end);
        let sel = caret_sel(&parsed, a, b);
        assert_eq!(&source[sel.0..sel.1], "stays");
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_inline(&ops, sel.0, sel.1, InlineFormat::Bold).unwrap();
        let after = tx.selection_after.unwrap();
        apply(&mut doc, tx, sel);
        assert_eq!(
            doc.source(),
            "Repeat me — **bold** **stays**!"
        );
        // Selection after still covers "stays".
        let parsed2 = doc.parsed().clone();
        let rich_after = parsed2.rich_selection_for_source(after.0, after.1);
        let (ra, rb) = rich_after.ordered();
        assert_eq!(ra, RichPoint::new(0, start));
        assert_eq!(rb, RichPoint::new(0, end));
        let content2 = parsed2.blocks[0].as_paragraph().unwrap();
        assert!(is_style(&parsed2, 0, start..end, |s| s.bold), "{}", content2.text);
        // Undo -> exact original bytes.
        doc.undo().unwrap();
        assert_eq!(doc.source(), source);
    }

    #[test]
    fn unbold_middle_and_end_inside_bold() {
        // Unbold a middle slice: **b**ol**d**
        let mut doc = MarkdownDocument::from_source("**bold**".to_owned(), false);
        let parsed = doc.parsed().clone();
        let a = RichPoint::new(0, 1);
        let b = RichPoint::new(0, 3);
        let sel = caret_sel(&parsed, a, b);
        assert_eq!(&doc.source()[sel.0..sel.1], "ol");
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_inline(&ops, sel.0, sel.1, InlineFormat::Bold).unwrap();
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), "**b**ol**d**");
        let parsed = doc.parsed().clone();
        let content = parsed.blocks[0].as_paragraph().unwrap();
        assert_eq!(content.text, "bold");
        let ol_span_styled = 1..3;
        assert!(!is_style(&parsed, 0, ol_span_styled, |s| s.bold));

        // Unbold at end: **b**old
        let mut doc = MarkdownDocument::from_source("**bold**".to_owned(), false);
        let parsed = doc.parsed().clone();
        let a = RichPoint::new(0, 1);
        let b = RichPoint::new(0, 4);
        let sel = caret_sel(&parsed, a, b);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_inline(&ops, sel.0, sel.1, InlineFormat::Bold).unwrap();
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), "**b**old");

        // Unbold whole word
        let mut doc = MarkdownDocument::from_source("hello **bold** world".to_owned(), false);
        let parsed = doc.parsed().clone();
        let a = RichPoint::new(0, 6);
        let b = RichPoint::new(0, 10);
        let sel = caret_sel(&parsed, a, b);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_inline(&ops, sel.0, sel.1, InlineFormat::Bold).unwrap();
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), "hello bold world");
    }

    fn is_style(
        parsed: &ParsedDoc,
        block: usize,
        disp: std::ops::Range<usize>,
        pred: impl Fn(InlineStyle) -> bool,
    ) -> bool {
        let content = parsed.blocks[block].as_paragraph().unwrap();
        let mut pos = disp.start;
        while pos < disp.end {
            let Some(idx) = content.span_at_disp(pos) else {
                return false;
            };
            let span = &content.spans[idx];
            if !pred(span.style) {
                return false;
            }
            pos = span.disp.end.min(disp.end);
        }
        true
    }

    #[test]
    fn enter_and_soft_break_preserve_crlf() {
        let (source, mut doc) = fixture_doc();
        let parsed = doc.parsed().clone();
        let repeated: Vec<usize> = parsed
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match &b.kind {
                BlockKind::Paragraph { content, .. }
                    if content.text == "Repeat me — bold stays!" =>
                {
                    Some(i)
                }
                _ => None,
            })
            .collect();
        let p = RichPoint::new(repeated[0], 6);
        let sel = caret_sel(&parsed, p, p);
        let ops = Ops::new(doc.source(), doc.parsed());
        let para_before = doc
            .parsed()
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Paragraph { .. }))
            .count();
        let tx = rich_enter(&ops, sel.0, sel.1, false).unwrap();
        let mut expected = source.clone();
        expected.insert_str(sel.0, "\r\n\r\n");
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), expected);
        let parsed = doc.parsed();
        let paras = parsed
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Paragraph { .. }))
            .count();
        assert_eq!(paras, para_before + 1);
        // Undo then try soft break
        doc.undo().unwrap();
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_enter(&ops, sel.0, sel.1, true).unwrap();
        let mut expected = source.clone();
        expected.insert_str(sel.0, "\\\r\n");
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), expected);
    }

    #[test]
    fn source_mode_edits_share_crlf_conventions() {
        let (source, mut doc) = fixture_doc();
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = source_enter(&ops, 10, 10).unwrap();
        let mut expected = source.clone();
        expected.insert_str(10, "\r\n");
        apply(&mut doc, tx, (10, 10));
        assert_eq!(doc.source(), expected);
        // Backspace removes the whole CRLF pair.
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = source_backspace(&ops, 12, 12).unwrap();
        apply(&mut doc, tx, (12, 12));
        assert_eq!(doc.source(), source);
        // Insert normalizes LF to CRLF.
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = source_insert(&ops, 10, 10, "a\nb").unwrap();
        let mut expected = source.clone();
        expected.insert_str(10, "a\r\nb");
        apply(&mut doc, tx, (10, 10));
        assert_eq!(doc.source(), expected);
    }

    #[test]
    fn list_quote_and_link_ops() {
        let mut doc = MarkdownDocument::from_source("hello world".to_owned(), false);
        let parsed = doc.parsed().clone();
        let sel = (6, 6);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_list(&ops, 0, 0, ListKind::Bullet).unwrap();
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), "- hello world");
        let parsed = doc.parsed();
        assert_eq!(
            parsed.blocks[0].marker.as_ref().unwrap().kind,
            ListMarkerKind::Bullet
        );
        // Quote
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_toggle_quote(&ops, 8, 8).unwrap();
        apply(&mut doc, tx, (8, 8));
        assert_eq!(doc.source(), "- > hello world");
        // Link wrap
        let mut doc = MarkdownDocument::from_source("see docs here".to_owned(), false);
        let parsed = doc.parsed().clone();
        let sel = caret_sel(
            &parsed,
            RichPoint::new(0, 4),
            RichPoint::new(0, 8),
        );
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = crate::markdown::ops::rich_set_link(&ops, sel.0, sel.1, "docs.md").unwrap();
        apply(&mut doc, tx, sel);
        assert_eq!(doc.source(), "see [docs](docs.md) here");
        let parsed = doc.parsed();
        let content = parsed.blocks[0].as_paragraph().unwrap();
        assert_eq!(content.text, "see docs here");
        let link_span = content
            .spans
            .iter()
            .find(|s| s.link.as_deref() == Some("docs.md"))
            .unwrap();
        assert_eq!(&content.text[link_span.disp.clone()], "docs");
    }

    #[test]
    fn non_ascii_and_composed_text_insert() {
        let mut doc = MarkdownDocument::from_source("cafe".to_owned(), false);
        let ops = Ops::new(doc.source(), doc.parsed());
        let tx = rich_insert(&ops, 4, 4, "\u{301} naïve 中文", None).unwrap();
        apply(&mut doc, tx, (4, 4));
        assert_eq!(doc.source(), "cafe\u{301} naïve 中文");
        let parsed = doc.parsed();
        let content = parsed.blocks[0].as_paragraph().unwrap();
        // Combining acute attaches to the previous grapheme cell; mapping to
        // source must round-trip.
        let src_sel = parsed.source_selection_for_rich(RichSelection {
            anchor: RichPoint::new(0, 0),
            head: RichPoint::new(0, content.text.len()),
        });
        assert_eq!(&doc.source()[src_sel.0..src_sel.1], doc.source());
    }
}

#[test]
fn bold_first_word_of_second_repeated_paragraph_fixture() {
    use crate::markdown::doc::MarkdownDocument;
    use crate::markdown::ops::{InlineFormat, Ops, rich_toggle_inline};
    let source = fixture();
    let doc = MarkdownDocument::from_source(source.clone(), false);
    let parsed = doc.parsed().clone();
    let second_start = source.match_indices("Repeat me — **bold** stays!").nth(1).unwrap().0;
    let sel = (second_start, second_start + 6);
    let ops = Ops::new(doc.source(), doc.parsed());
    let tx = rich_toggle_inline(&ops, sel.0, sel.1, InlineFormat::Bold).unwrap();
    let mut doc2 = doc.clone();
    doc2.apply_transaction(tx, sel).unwrap();
    let mut expected = source.clone();
    expected.replace_range(sel.0..sel.1, "**Repeat**");
    assert_eq!(doc2.source(), expected);
}
