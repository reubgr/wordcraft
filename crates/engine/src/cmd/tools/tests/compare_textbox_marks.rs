//! Regression tests for #5924 (behaviour 3a): propagating revision marks into text-box stories
//! on compare delete/insert, plus saved-XML and Accept/Reject All verification.

use super::*;

/// Extracts `word/document.xml` from a document serialized as `.docx`.
fn saved_document_xml(doc: &Document) -> String {
    let bytes = wordcraft_docx::write(doc).expect("write docx");
    let mut zip = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).expect("open docx zip");
    let raw = zip.read("word/document.xml", 16 << 20).expect("read document.xml").expect("word/document.xml present");
    String::from_utf8(raw).expect("valid utf-8 document.xml")
}

/// Extracts every `<w:txbxContent>...</w:txbxContent>` fragment from `xml` (Choice and Fallback).
fn txbx_contents(xml: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<w:txbxContent>") {
        let after = &rest[start + "<w:txbxContent>".len()..];
        let Some(end) = after.find("</w:txbxContent>") else { break };
        out.push(&after[..end]);
        rest = &after[end + "</w:txbxContent>".len()..];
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

/// Probe `repro_b` shape: single paragraph carrying one text box `"Box boilerplate"`, deleted
/// by compare against `"Revised"`. Both the model's text-box story and the saved XML's
/// `<w:txbxContent>` must carry deletion marks (`<w:del>` / `<w:delText>`), not bare `<w:t>`.
#[test]
fn compare_deleted_textbox_repro_b_marks_story_and_writes_deltext() {
    let mut s = Session::new(Document::new());
    s.run("insert.textBox", &json!({"text": "Box boilerplate"})).unwrap();

    let next = Document::from_text("Revised");
    with_saved_docx("repro-b", &next, |path| {
        s.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new", "author": "Compare Study"})).unwrap();
    });

    // Model: text-box story paragraphs and runs must carry the deletion mark.
    let tb_id = s.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).expect("text box part");
    let tb_para = s.doc.parts[&tb_id].blocks[0].as_para().expect("text box para");
    assert!(tb_para.runs.iter().all(|r| r.props.del.is_some()), "deleted box runs must be marked deleted: {:?}", tb_para.runs);
    assert!(tb_para.mark.del.is_some(), "deleted box paragraph mark must be marked deleted");

    // Saved XML: <w:txbxContent> must serialize deleted box text as <w:delText>, not <w:t>.
    let xml = saved_document_xml(&s.doc);
    let contents = txbx_contents(&xml);
    assert!(!contents.is_empty(), "expected <w:txbxContent> in saved XML");
    for c in &contents {
        assert!(c.contains("<w:del "), "txbxContent missing <w:del>: {c}");
        assert!(c.contains("<w:delText") && c.contains("Box boilerplate"), "txbxContent missing <w:delText> for box text: {c}");
        assert!(!c.contains("<w:t>") && !c.contains("<w:t "), "txbxContent must not emit <w:t> for deleted box text: {c}");
    }
}
