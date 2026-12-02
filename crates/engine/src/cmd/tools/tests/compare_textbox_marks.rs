//! Regression tests for #5924 (behaviour 3a): propagating revision marks into text-box stories
//! on compare delete/insert, plus nested structures, cycle guard, symmetry sweep, saved-XML
//! assertions, and Accept/Reject All verification.

use super::*;

/// Extracts a named XML entry (e.g. `word/document.xml` or `word/footnotes.xml`) from a document
/// serialized as `.docx`.
fn saved_part_xml(doc: &Document, entry: &str) -> String {
    let bytes = wordcraft_docx::write(doc).expect("write docx");
    let mut zip = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).expect("open docx zip");
    let raw = zip.read(entry, 16 << 20).expect("read zip entry").unwrap_or_else(|| panic!("{entry} missing from saved docx"));
    String::from_utf8(raw).expect("valid utf-8 xml")
}

/// Extracts `word/document.xml` from a document serialized as `.docx`.
fn saved_document_xml(doc: &Document) -> String {
    saved_part_xml(doc, "word/document.xml")
}

/// Extracts every `<w:txbxContent>...</w:txbxContent>` fragment from `xml` (Choice and Fallback,
/// handling nested `<w:txbxContent>` by tracking tag depth).
fn txbx_contents(xml: &str) -> Vec<&str> {
    let open_tag = "<w:txbxContent>";
    let close_tag = "</w:txbxContent>";
    let mut out = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = xml[search_from..].find(open_tag) {
        let content_start = search_from + rel + open_tag.len();
        let mut depth = 1usize;
        let mut cursor = content_start;
        while depth > 0 {
            let next_open = xml[cursor..].find(open_tag).map(|i| cursor + i);
            let next_close = xml[cursor..].find(close_tag).map(|i| cursor + i);
            match (next_open, next_close) {
                (Some(o), Some(c)) if o < c => {
                    depth += 1;
                    cursor = o + open_tag.len();
                }
                (_, Some(c)) => {
                    depth -= 1;
                    if depth == 0 {
                        out.push(&xml[content_start..c]);
                    }
                    cursor = c + close_tag.len();
                }
                _ => break,
            }
        }
        search_from = content_start;
    }
    out
}

/// Saves `doc` to a unique temp `.docx`, invokes `f(path)`, and removes the file.
fn with_saved_docx<R>(tag: &str, doc: &Document, f: impl FnOnce(&std::path::Path) -> R) -> R {
    let path = std::env::temp_dir().join(format!("wc-5924-{tag}-{}.docx", std::process::id()));
    crate::io::save_path(&path, doc).expect("save temp docx");
    let out = f(&path);
    let _ = std::fs::remove_file(&path);
    out
}

/// Builds a text-box `InlineObject::Shape` referencing `story_id`.
fn textbox_shape(story_id: u32) -> InlineObject {
    InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 120.0,
        h: 60.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(story_id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// Asserts every paragraph and run inside `blocks` (including nested tables) matches the expected
/// `(expect_del, expect_ins)` revision state.
fn assert_blocks_marked(blocks: &[Arc<Block>], expect_del: bool, expect_ins: bool, label: &str) {
    let mut stack: Vec<&Block> = blocks.iter().map(|b| &**b).collect();
    while let Some(blk) = stack.pop() {
        match blk {
            Block::Para(p) => {
                for r in &p.runs {
                    assert_eq!(r.props.del.is_some(), expect_del, "{label}: run del mismatch in {:?}", p.text);
                    assert_eq!(r.props.ins.is_some(), expect_ins, "{label}: run ins mismatch in {:?}", p.text);
                }
                assert_eq!(p.mark.del.is_some(), expect_del, "{label}: mark del mismatch in {:?}", p.text);
                assert_eq!(p.mark.ins.is_some(), expect_ins, "{label}: mark ins mismatch in {:?}", p.text);
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(|cb| &**cb));
                    }
                }
            }
        }
    }
}

/// Probe `repro_b` shape: single paragraph carrying one text box `"Box boilerplate"`, deleted
/// by compare against `"Revised"` (`word_diff` `Op::Del` on `Tok::Obj`). Asserts model marks,
/// saved `<w:txbxContent>` XML (`<w:delText>`, no `<w:t>`), and both Accept All and Reject All
/// endpoints on model and saved XML.
#[test]
fn compare_deleted_textbox_repro_b_marks_story_and_writes_deltext() {
    let mut s = Session::new(Document::new());
    s.run("insert.textBox", &json!({"text": "Box boilerplate"})).unwrap();

    let next = Document::from_text("Revised");
    with_saved_docx("repro-b", &next, |path| {
        s.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new", "author": "Compare Study"})).unwrap();
    });

    // Model: anchor and text-box story carry the same deletion revision.
    let body_para = s.doc.body[0].as_para().expect("body para");
    let anchor_off = body_para.object_offsets()[0];
    let anchor_del = body_para.props_of_char(anchor_off).del;
    assert!(anchor_del.is_some(), "anchor run must be marked deleted");

    let tb_id = s.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("text box part");
    assert_blocks_marked(&s.doc.parts[&tb_id].blocks, true, false, "repro_b deleted box");
    let tb_para = s.doc.parts[&tb_id].blocks[0].as_para().expect("text box para");
    assert_eq!(tb_para.runs[0].props.del, anchor_del, "story run shares anchor deletion revision");

    // Saved XML: <w:txbxContent> must serialize deleted box text as <w:delText>, not <w:t>.
    let xml = saved_document_xml(&s.doc);
    let contents = txbx_contents(&xml);
    assert!(!contents.is_empty(), "expected <w:txbxContent> in saved XML");
    for c in &contents {
        assert!(c.contains("<w:del "), "txbxContent missing <w:del>: {c}");
        assert!(c.contains("<w:delText") && c.contains("Box boilerplate"), "txbxContent missing <w:delText> for box text: {c}");
        assert!(!c.contains("<w:t>") && !c.contains("<w:t "), "txbxContent must not emit <w:t> for deleted box text: {c}");
    }

    // Accept All removes the deleted box on model and saved XML.
    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(accepted.doc.plain_text(StoryRef::Body), "Revised");
    assert!(accepted.doc.revisions.is_empty());
    assert!(!accepted.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox), "deleted box pruned after Accept All");
    let acc_xml = saved_document_xml(&accepted.doc);
    assert!(!acc_xml.contains("Box boilerplate"), "Accept All XML must not contain deleted box text");
    assert!(!acc_xml.contains("<w:delText") && !acc_xml.contains("<w:del "), "Accept All XML has no deletions");

    // Reject All restores the deleted box cleanly (unmarked) on model and saved XML.
    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert!(rejected.doc.revisions.is_empty());
    let rej_tb = rejected.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("restored text box");
    assert_eq!(rejected.doc.plain_text(StoryRef::Part(rej_tb)), "Box boilerplate");
    assert_blocks_marked(&rejected.doc.parts[&rej_tb].blocks, false, false, "repro_b rejected box");
    let rej_xml = saved_document_xml(&rejected.doc);
    let rej_contents = txbx_contents(&rej_xml);
    assert!(!rej_contents.is_empty());
    for c in &rej_contents {
        assert!(c.contains("<w:t") && c.contains("Box boilerplate"), "Reject All XML restores box text as <w:t>: {c}");
        assert!(!c.contains("<w:del") && !c.contains("<w:delText") && !c.contains("<w:ins"), "Reject All XML has no revision tags: {c}");
    }
}

/// Whole-paragraph delete and insert (`mark_block` path) plus paired-paragraph insert (`word_diff`
/// `Op::Ins` path) propagate revision marks into text-box stories, write `<w:delText>` / `<w:ins>`
/// in saved XML, and resolve cleanly under both Accept All and Reject All.
#[test]
fn compare_whole_block_and_inserted_textboxes_propagate_and_resolve() {
    // 1. Whole-paragraph deletion (mark_block path): 2 paragraphs -> 1 paragraph.
    let mut orig_del = Session::new(Document::from_text("Keep line.\n"));
    orig_del.run("caret.set", &json!({"pos": Pos::body(1, 0)})).unwrap();
    orig_del.run("insert.textBox", &json!({"text": "Whole para deleted box"})).unwrap();
    let rev_del = Document::from_text("Keep line.");
    with_saved_docx("whole-del", &rev_del, |path| {
        orig_del.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();
    });
    let tb_id = orig_del.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("deleted box");
    assert_blocks_marked(&orig_del.doc.parts[&tb_id].blocks, true, false, "whole-block deleted box");
    let xml = saved_document_xml(&orig_del.doc);
    for c in txbx_contents(&xml) {
        assert!(c.contains("<w:delText") && c.contains("Whole para deleted box"), "missing delText: {c}");
        assert!(!c.contains("<w:t>") && !c.contains("<w:t "), "unexpected <w:t> in deleted box: {c}");
    }
    let mut acc = Session::new(orig_del.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert!(!acc.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox));
    assert!(!saved_document_xml(&acc.doc).contains("Whole para deleted box"));
    let mut rej = Session::new(orig_del.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_tb = rej.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("restored box");
    assert_eq!(rej.doc.plain_text(StoryRef::Part(rej_tb)), "Whole para deleted box");
    assert_blocks_marked(&rej.doc.parts[&rej_tb].blocks, false, false, "whole-block rejected box");
    assert!(txbx_contents(&saved_document_xml(&rej.doc)).iter().all(|c| c.contains("<w:t") && !c.contains("<w:del")));

    // 2. Whole-paragraph insertion (mark_block path): 1 paragraph -> 2 paragraphs with text box.
    let mut rev_ins = Session::new(Document::from_text("Keep line.\n"));
    rev_ins.run("caret.set", &json!({"pos": Pos::body(1, 0)})).unwrap();
    rev_ins.run("insert.textBox", &json!({"text": "Whole para inserted box"})).unwrap();
    let mut orig_ins = Session::new(Document::from_text("Keep line."));
    with_saved_docx("whole-ins", &rev_ins.doc, |path| {
        orig_ins.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();
    });
    let ins_tb = orig_ins.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("inserted box");
    assert_blocks_marked(&orig_ins.doc.parts[&ins_tb].blocks, false, true, "whole-block inserted box");
    let xml = saved_document_xml(&orig_ins.doc);
    assert!(!txbx_contents(&xml).is_empty());
    for c in txbx_contents(&xml) {
        assert!(c.contains("<w:ins ") && c.contains("Whole para inserted box"), "missing <w:ins> in inserted box: {c}");
        assert!(!c.contains("<w:delText"), "unexpected delText in inserted box: {c}");
    }
    let mut acc = Session::new(orig_ins.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_tb = acc.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("kept inserted box");
    assert_eq!(acc.doc.plain_text(StoryRef::Part(acc_tb)), "Whole para inserted box");
    assert_blocks_marked(&acc.doc.parts[&acc_tb].blocks, false, false, "accepted inserted box");
    assert!(txbx_contents(&saved_document_xml(&acc.doc)).iter().all(|c| c.contains("<w:t") && !c.contains("<w:ins")));
    let mut rej = Session::new(orig_ins.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert!(!rej.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox));
    assert!(!saved_document_xml(&rej.doc).contains("Whole para inserted box"));
}

/// Paired-paragraph insertion (`word_diff` `Op::Ins` on `Tok::Obj`) propagates insertion marks
/// into the inserted text-box story and resolves cleanly on Accept All and Reject All.
#[test]
fn compare_word_diff_inserted_textbox_propagates_and_resolves() {
    let mut rev_wd = Session::new(Document::new());
    rev_wd.run("insert.textBox", &json!({"text": "Word diff inserted box"})).unwrap();
    let mut orig_wd = Session::new(Document::from_text("Original"));
    with_saved_docx("word-diff-ins", &rev_wd.doc, |path| {
        orig_wd.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();
    });
    let wd_tb =
        orig_wd.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("word_diff inserted box");
    assert_blocks_marked(&orig_wd.doc.parts[&wd_tb].blocks, false, true, "word_diff inserted box");
    assert!(txbx_contents(&saved_document_xml(&orig_wd.doc)).iter().all(|c| c.contains("<w:ins ") && c.contains("Word diff inserted box")));

    let mut acc = Session::new(orig_wd.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_tb = acc.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("kept inserted box");
    assert_eq!(acc.doc.plain_text(StoryRef::Part(acc_tb)), "Word diff inserted box");
    assert_blocks_marked(&acc.doc.parts[&acc_tb].blocks, false, false, "accepted word_diff box");
    assert!(txbx_contents(&saved_document_xml(&acc.doc)).iter().all(|c| c.contains("<w:t") && !c.contains("<w:ins")));

    let mut rej = Session::new(orig_wd.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej.doc.plain_text(StoryRef::Body), "Original");
    assert!(!rej.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox));
    assert!(!saved_document_xml(&rej.doc).contains("Word diff inserted box"));
}

/// Builds a document whose paragraph 1 anchors an outer text box containing:
/// - paragraph text (`"Outer text"`),
/// - a 1x2 table with cell text (`"Table cell text"`) and a nested text box (`"Inner nested box"`),
/// - a grouped shape containing a text box (`"Grouped box text"`).
fn doc_with_nested_textbox_structure() -> Document {
    let mut doc = Document::from_text("Keep header.");
    let inner_id = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Inner nested box", CharProps::default()))]);
    let group_tb_id =
        doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Grouped box text", CharProps::default()))]);

    let mut cell_with_box = Paragraph::new();
    let _ = cell_with_box.insert_object(0, textbox_shape(inner_id), &CharProps::default());
    let table = wordcraft_doc::table::Table {
        props: Default::default(),
        grid: vec![100.0, 100.0],
        rows: vec![wordcraft_doc::table::Row {
            props: Default::default(),
            cells: vec![
                wordcraft_doc::table::Cell {
                    props: Default::default(),
                    blocks: vec![para_block(Paragraph::with_text("Table cell text", CharProps::default()))],
                    controls: Default::default(),
                },
                wordcraft_doc::table::Cell { props: Default::default(), blocks: vec![para_block(cell_with_box)], controls: Default::default() },
            ],
            controls: Default::default(),
        }],
        controls: Default::default(),
    };

    let group_obj = InlineObject::Group {
        w: 150.0,
        h: 80.0,
        float: Default::default(),
        ch_w: 150.0,
        ch_h: 80.0,
        children: vec![wordcraft_doc::para::GroupChild { x: 0.0, y: 0.0, obj: textbox_shape(group_tb_id) }],
        canvas: None,
    };
    let mut group_para = Paragraph::new();
    let _ = group_para.insert_object(0, group_obj, &CharProps::default());

    let outer_id = doc.add_part(
        wordcraft_doc::PartKind::TextBox,
        vec![para_block(Paragraph::with_text("Outer text", CharProps::default())), Arc::new(Block::Table(table)), para_block(group_para)],
    );

    let mut anchor_para = Paragraph::new();
    let _ = anchor_para.insert_object(0, textbox_shape(outer_id), &CharProps::default());
    doc.body.push(para_block(anchor_para));
    doc
}

/// Nested text boxes, tables inside boxes, and grouped shapes all receive propagated delete and
/// insert marks, emit `<w:delText>` / `<w:ins>` in saved XML, and resolve cleanly on Accept/Reject.
#[test]
fn compare_nested_textboxes_tables_and_groups_propagate_marks() {
    // Delete direction: nested box structure deleted.
    let mut s_del = Session::new(doc_with_nested_textbox_structure());
    let plain = Document::from_text("Keep header.");
    with_saved_docx("nested-del", &plain, |path| {
        s_del.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();
    });
    let tb_parts: Vec<&wordcraft_doc::Part> = s_del.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox).collect();
    assert_eq!(tb_parts.len(), 3, "outer, inner, and grouped text boxes present");
    for part in tb_parts {
        assert_blocks_marked(&part.blocks, true, false, "nested deleted box");
    }
    let del_xml = saved_document_xml(&s_del.doc);
    let del_contents = txbx_contents(&del_xml);
    assert!(!del_contents.is_empty());
    let joined_del = del_contents.join("\n");
    for phrase in ["Outer text", "Table cell text", "Inner nested box", "Grouped box text"] {
        assert!(joined_del.contains(phrase), "saved XML missing deleted phrase {phrase:?}");
    }
    for c in &del_contents {
        assert!(c.contains("<w:delText"), "nested deleted txbxContent missing <w:delText>: {c}");
        assert!(!c.contains("<w:t>") && !c.contains("<w:t "), "nested deleted txbxContent emitted <w:t>: {c}");
    }
    let mut acc = Session::new(s_del.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert!(!acc.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox));
    assert!(txbx_contents(&saved_document_xml(&acc.doc)).is_empty());
    let mut rej = Session::new(s_del.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox).count(), 3);
    for part in rej.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        assert_blocks_marked(&part.blocks, false, false, "nested rejected box");
    }
    let rej_xml = saved_document_xml(&rej.doc);
    for phrase in ["Outer text", "Table cell text", "Inner nested box", "Grouped box text"] {
        assert!(rej_xml.contains(phrase), "Reject All XML missing restored phrase {phrase:?}");
    }
    assert!(!rej_xml.contains("<w:delText") && !rej_xml.contains("<w:del "));

    // Insert direction: nested box structure inserted.
    let rev_nested = doc_with_nested_textbox_structure();
    let mut s_ins = Session::new(Document::from_text("Keep header."));
    with_saved_docx("nested-ins", &rev_nested, |path| {
        s_ins.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();
    });
    let ins_parts: Vec<&wordcraft_doc::Part> = s_ins.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox).collect();
    assert_eq!(ins_parts.len(), 3, "outer, inner, and grouped text boxes adopted");
    for part in ins_parts {
        assert_blocks_marked(&part.blocks, false, true, "nested inserted box");
    }
    let ins_xml = saved_document_xml(&s_ins.doc);
    for c in txbx_contents(&ins_xml) {
        assert!(c.contains("<w:ins "), "nested inserted txbxContent missing <w:ins>: {c}");
    }
    let mut acc_ins = Session::new(s_ins.doc.clone());
    acc_ins.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc_ins.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox).count(), 3);
    for part in acc_ins.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        assert_blocks_marked(&part.blocks, false, false, "nested accepted box");
    }
    let mut rej_ins = Session::new(s_ins.doc.clone());
    rej_ins.run("review.rejectAll", &json!({})).unwrap();
    assert!(!rej_ins.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox));
    assert!(txbx_contents(&saved_document_xml(&rej_ins.doc)).is_empty());
}

/// Symmetry sweep (`diff_notes`): a text box anchored inside a wholly deleted or wholly inserted
/// footnote receives the footnote's revision mark and serializes `<w:delText>` / `<w:ins>` in
/// `word/footnotes.xml`.
#[test]
fn compare_deleted_and_inserted_footnote_propagates_marks_into_nested_textbox() {
    let mut orig = Session::new(Document::from_text("Body with original note."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Body with original note.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Old footnote "})).unwrap();
    let orig_fn_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let orig_tb_id =
        orig.doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Footnote deleted box", CharProps::default()))]);
    if let Some(Block::Para(p)) = orig.doc.parts.get_mut(&orig_fn_id).and_then(|part| part.blocks.get_mut(0)).map(Arc::make_mut) {
        let at = p.len();
        let _ = p.insert_object(at, textbox_shape(orig_tb_id), &CharProps::default());
    }

    let mut rev = Session::new(Document::from_text("Body with replacement note."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Body with replacement note.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Fresh footnote "})).unwrap();
    let rev_fn_id = rev.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let rev_tb_id =
        rev.doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Footnote inserted box", CharProps::default()))]);
    if let Some(Block::Para(p)) = rev.doc.parts.get_mut(&rev_fn_id).and_then(|part| part.blocks.get_mut(0)).map(Arc::make_mut) {
        let at = p.len();
        let _ = p.insert_object(at, textbox_shape(rev_tb_id), &CharProps::default());
    }

    with_saved_docx("fn-tb", &rev.doc, |path| {
        orig.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();
    });

    let mut saw_del = false;
    let mut saw_ins = false;
    for part in orig.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        let txt = part.blocks[0].as_para().map(Paragraph::plain_text).unwrap_or_default();
        if txt == "Footnote deleted box" {
            assert_blocks_marked(&part.blocks, true, false, "deleted footnote text box");
            saw_del = true;
        } else if txt == "Footnote inserted box" {
            assert_blocks_marked(&part.blocks, false, true, "inserted footnote text box");
            saw_ins = true;
        }
    }
    assert!(saw_del && saw_ins, "expected both deleted and inserted footnote text boxes");

    let fn_xml = saved_part_xml(&orig.doc, "word/footnotes.xml");
    let fn_boxes = txbx_contents(&fn_xml);
    assert!(fn_boxes.iter().any(|c| c.contains("<w:delText") && c.contains("Footnote deleted box") && !c.contains("<w:t>") && !c.contains("<w:t ")));
    assert!(fn_boxes.iter().any(|c| c.contains("<w:ins ") && c.contains("Footnote inserted box")));

    // Accept All keeps only the inserted footnote's text box (unmarked); Reject All keeps only the deleted one.
    let mut acc = Session::new(orig.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_texts: Vec<String> = acc
        .doc
        .parts
        .values()
        .filter(|p| p.kind == wordcraft_doc::PartKind::TextBox)
        .filter_map(|p| p.blocks.first().and_then(|b| b.as_para()).map(Paragraph::plain_text))
        .collect();
    assert_eq!(acc_texts, vec!["Footnote inserted box"]);

    let mut rej = Session::new(orig.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_texts: Vec<String> = rej
        .doc
        .parts
        .values()
        .filter(|p| p.kind == wordcraft_doc::PartKind::TextBox)
        .filter_map(|p| p.blocks.first().and_then(|b| b.as_para()).map(Paragraph::plain_text))
        .collect();
    assert_eq!(rej_texts, vec!["Footnote deleted box"]);
}

/// Hostile cyclic text-box graphs (`A -> B -> A` and self-loop `C -> C`) must terminate without
/// looping, mark every reachable story once, and survive Accept/Reject All.
#[test]
fn compare_cyclic_textbox_graph_terminates_and_marks_once() {
    let mut doc = Document::from_text("Keep.");
    let tb_a = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box A ", CharProps::default()))]);
    let tb_b = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box B ", CharProps::default()))]);
    let tb_self = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box Self ", CharProps::default()))]);

    for (owner, target) in [(tb_a, tb_b), (tb_b, tb_a), (tb_self, tb_self)] {
        if let Some(Block::Para(p)) = doc.parts.get_mut(&owner).and_then(|part| part.blocks.get_mut(0)).map(Arc::make_mut) {
            let at = p.len();
            let _ = p.insert_object(at, textbox_shape(target), &CharProps::default());
        }
    }

    let mut anchor_para = Paragraph::new();
    let _ = anchor_para.insert_object(0, textbox_shape(tb_a), &CharProps::default());
    let at = anchor_para.len();
    let _ = anchor_para.insert_object(at, textbox_shape(tb_self), &CharProps::default());
    doc.body.push(para_block(anchor_para));

    let mut s = Session::new(doc);
    s.run("review.compare", &json!({"text": "Keep.", "showIn": "new"})).unwrap();

    for id in [tb_a, tb_b, tb_self] {
        assert_blocks_marked(&s.doc.parts[&id].blocks, true, false, "cyclic deleted box");
    }

    let mut acc = Session::new(s.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert!(!acc.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox));

    let mut rej = Session::new(s.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    for id in [tb_a, tb_b, tb_self] {
        assert_blocks_marked(&rej.doc.parts[&id].blocks, false, false, "cyclic rejected box");
    }
}

/// Symmetry sweep checks: atomic fields (`InlineObject::Field`), span fields (`FieldStart`..`FieldEnd`),
/// hyperlinks (`CharProps.link`), and unchanged text boxes alongside deleted ones serialize
/// `<w:delText>` / `<w:t>` accurately and resolve cleanly on Accept/Reject All.
#[test]
fn compare_symmetry_sweep_fields_hyperlinks_and_unchanged_textbox() {
    // 1. Atomic field + span field + hyperlink deleted whole.
    let mut doc = Document::from_text("Anchor.");

    let mut field_para = Paragraph::new();
    let _ = field_para.insert_object(
        0,
        InlineObject::Field { instr: "DATE".into(), result: "2026-12-01".into(), locked: false, dirty: false, code: false, form: String::new() },
        &CharProps::default(),
    );
    doc.body.push(para_block(field_para));

    let mut span_para = Paragraph::new();
    let _ = span_para.insert_object(0, InlineObject::FieldStart { instr: "TITLE".into(), locked: false, dirty: false }, &CharProps::default());
    let at = span_para.len();
    let _ = span_para.insert_text(at, "Field span text", &CharProps::default());
    let at = span_para.len();
    let _ = span_para.insert_object(at, InlineObject::FieldEnd, &CharProps::default());
    doc.body.push(para_block(span_para));

    let link_props = CharProps { link: Some("https://example.com".into()), ..CharProps::default() };
    doc.body.push(para_block(Paragraph::with_text("Linked words", link_props)));
    doc.body.push(para_block(Paragraph::with_text("Tail.", CharProps::default())));

    let mut s = Session::new(doc);
    s.run("review.compare", &json!({"text": "Anchor.\nTail.", "showIn": "new"})).unwrap();

    let xml = saved_document_xml(&s.doc);
    assert!(xml.contains("<w:delInstrText") && xml.contains("DATE"), "deleted atomic field writes delInstrText: {xml}");
    assert!(xml.contains("<w:delText") && xml.contains("2026-12-01"), "deleted atomic field writes delText: {xml}");
    assert!(xml.contains("TITLE") && xml.contains("Field span text"), "deleted span field present: {xml}");
    assert!(xml.contains("<w:hyperlink") && xml.contains("Linked words"), "deleted hyperlink present: {xml}");
    for phrase in ["2026-12-01", "Field span text", "Linked words"] {
        assert!(!xml.contains(&format!(">{phrase}</w:t>")), "deleted phrase {phrase:?} must not serialize as <w:t>: {xml}");
        assert!(xml.contains(&format!(">{phrase}</w:delText>")), "deleted phrase {phrase:?} must serialize as <w:delText>: {xml}");
    }

    let mut acc = Session::new(s.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc.doc.plain_text(StoryRef::Body), "Anchor.\nTail.");

    let mut rej = Session::new(s.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_xml = saved_document_xml(&rej.doc);
    for phrase in ["2026-12-01", "Field span text", "Linked words"] {
        assert!(rej_xml.contains(&format!(">{phrase}</w:t>")), "Reject All restores {phrase:?} as <w:t>");
    }
    assert!(!rej_xml.contains("<w:delText"));

    // 2. Unchanged text box stays unmarked while a sibling deleted text box gets delText.
    let mut orig_mix = Session::new(Document::from_text("Stay.\nGone."));
    orig_mix.run("caret.set", &json!({"pos": Pos::body(0, "Stay.".len())})).unwrap();
    orig_mix.run("insert.textBox", &json!({"text": "Kept box"})).unwrap();
    orig_mix.run("caret.set", &json!({"pos": Pos::body(1, "Gone.".len())})).unwrap();
    orig_mix.run("insert.textBox", &json!({"text": "Deleted box"})).unwrap();

    let mut rev_mix = Session::new(Document::from_text("Stay."));
    rev_mix.run("caret.set", &json!({"pos": Pos::body(0, "Stay.".len())})).unwrap();
    rev_mix.run("insert.textBox", &json!({"text": "Kept box"})).unwrap();

    let r = with_saved_docx("mix-kept", &rev_mix.doc, |path| {
        orig_mix.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap()
    });
    assert_eq!(r["changes"], 1, "only the deleted paragraph counts as a change");

    let mix_xml = saved_document_xml(&orig_mix.doc);
    let mix_boxes = txbx_contents(&mix_xml);
    assert!(mix_boxes.iter().any(|c| c.contains(">Kept box</w:t>") && !c.contains("<w:del")));
    assert!(mix_boxes.iter().any(|c| c.contains(">Deleted box</w:delText>") && !c.contains("<w:t>") && !c.contains("<w:t ")));
}
