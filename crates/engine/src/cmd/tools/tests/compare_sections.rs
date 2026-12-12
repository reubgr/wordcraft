//! Regression tests for #6276: deleted sections must not leave their header/footer parts live and
//! referenced in Compare output, while surviving sections (including a surviving final section)
//! keep their headers, footers, variants, `title_page`, and link-to-previous chains intact.

use super::*;
use std::collections::BTreeSet;
use wordcraft_doc::PartKind;
use wordcraft_doc::section::{HeaderSet, SectionProps};

/// Adds a single-paragraph header or footer story to `doc` and returns its part ID.
fn add_hf(doc: &mut Document, footer: bool, text: &str) -> u32 {
    let kind = if footer { PartKind::Footer } else { PartKind::Header };
    let mut p = Paragraph::new();
    let _ = p.insert_text(0, text, &CharProps::default());
    doc.add_part(kind, vec![Arc::new(Block::Para(p))])
}

/// Builds an empty paragraph carrying a section break with `props`.
fn break_para(props: SectionProps) -> Arc<Block> {
    let mut p = Paragraph::new();
    p.section = Some(Box::new(props));
    Arc::new(Block::Para(p))
}

/// Builds a plain text paragraph block.
fn text_para(text: &str) -> Arc<Block> {
    let mut p = Paragraph::new();
    let _ = p.insert_text(0, text, &CharProps::default());
    Arc::new(Block::Para(p))
}

/// Every header/footer part ID referenced directly by any section in `doc`.
fn referenced_hf_ids(doc: &Document) -> BTreeSet<u32> {
    let mut ids = BTreeSet::new();
    for (_, sec) in doc.sections() {
        for set in [&sec.headers, &sec.footers] {
            for id in [set.default, set.first, set.even].into_iter().flatten() {
                ids.insert(id);
            }
        }
    }
    ids
}

/// Every `PartKind::Header | PartKind::Footer` ID stored in `doc.parts`.
fn stored_hf_ids(doc: &Document) -> BTreeSet<u32> {
    doc.parts.iter().filter(|(_, p)| matches!(p.kind, PartKind::Header | PartKind::Footer)).map(|(&id, _)| id).collect()
}

/// Asserts that every section header/footer reference resolves to a real part in `doc.parts` and
/// no unreferenced header/footer part is orphaned in `doc.parts`.
fn assert_no_dangling_or_orphaned_hf(doc: &Document, label: &str) {
    let refs = referenced_hf_ids(doc);
    let stored = stored_hf_ids(doc);
    for id in &refs {
        let part = doc.parts.get(id).unwrap_or_else(|| panic!("{label}: dangling header/footer ref {id}"));
        assert!(
            matches!(part.kind, PartKind::Header | PartKind::Footer),
            "{label}: section ref {id} points to non-header/footer part {:?}",
            part.kind
        );
    }
    assert_eq!(refs, stored, "{label}: stored header/footer parts must match referenced parts exactly");
}

/// Live (non-deleted) plain text of a story part.
fn live_part_text(doc: &Document, id: u32) -> String {
    let Some(part) = doc.parts.get(&id) else { return String::new() };
    part.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.final_text()).collect::<Vec<_>>().join("\n")
}

/// Asserts that every paragraph in header/footer `id` has all runs and its paragraph mark marked deleted.
fn assert_part_wholly_deleted(doc: &Document, id: u32, label: &str) {
    let part = doc.parts.get(&id).unwrap_or_else(|| panic!("{label}: missing part {id}"));
    assert!(!part.blocks.is_empty(), "{label}: part {id} has blocks");
    for b in &part.blocks {
        let p = b.as_para().unwrap_or_else(|| panic!("{label}: expected paragraph in part {id}"));
        assert!(p.mark.del.is_some(), "{label}: part {id} paragraph mark must carry del");
        assert!(p.runs.iter().all(|r| r.props.del.is_some()), "{label}: all runs in deleted part {id} must carry del");
        assert!(p.final_text().is_empty(), "{label}: deleted part {id} must have no live text");
    }
}

/// Asserts that header/footer `id` has live, unmarked text equal to `expected`.
fn assert_part_live(doc: &Document, id: u32, expected: &str, label: &str) {
    let part = doc.parts.get(&id).unwrap_or_else(|| panic!("{label}: missing part {id}"));
    for b in &part.blocks {
        let p = b.as_para().unwrap_or_else(|| panic!("{label}: expected paragraph in part {id}"));
        assert!(p.mark.del.is_none() && p.mark.ins.is_none(), "{label}: live part {id} mark must be unmarked");
        assert!(p.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none()), "{label}: live part {id} runs must be unmarked");
    }
    assert_eq!(live_part_text(doc, id), expected, "{label}: live part {id} text");
}

/// Saves `rev` to disk, compares `base` against `rev` with baseline options, and also returns the
/// DOCX-roundtripped compared document.
fn compare_and_roundtrip(tmp: &TempTestDir, tag: &str, base: Document, rev: &Document) -> (Document, Document) {
    let rev_path = tmp.path(&format!("{tag}-rev.docx"));
    let cmp_path = tmp.path(&format!("{tag}-cmp.docx"));
    crate::io::save_path(&rev_path, rev).unwrap();
    let mut s = Session::new(base);
    s.run(
        "review.compare",
        &json!({
            "path": rev_path.to_string_lossy(),
            "caseChanges": true,
            "whiteSpace": true,
            "formatting": true,
            "level": "word",
            "showIn": "new",
        }),
    )
    .unwrap();
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();
    (s.doc, reopened)
}

/// Runs Accept All or Reject All on `doc`, saves/reopens through DOCX, and returns the result.
fn resolve_and_roundtrip(tmp: &TempTestDir, tag: &str, doc: Document, accept: bool) -> Document {
    let mut s = Session::new(doc);
    let cmd = if accept { "review.acceptAll" } else { "review.rejectAll" };
    s.run(cmd, &json!({})).unwrap();
    let path = tmp.path(&format!("{tag}-{}.docx", if accept { "acc" } else { "rej" }));
    crate::io::save_path(&path, &s.doc).unwrap();
    crate::io::open_path(&path).unwrap()
}

/// #6276 floor case: revised removes section 2 (and its header "Second Section Header").
/// Compare output must not leave "Second Section Header" as live text, Accept All must equal
/// revised (no headerReference or header part), and Reject All must restore the original.
#[test]
fn deleted_final_section_header_does_not_survive_live_and_roundtrips_accept_reject() {
    let tmp = TempTestDir::new("wc-cmp-6276-floor");

    let mut base = Document::new();
    base.body = vec![
        text_para("The committee reviewed the draft agreement on Tuesday and approved the revised budget for the coming fiscal year."),
        break_para(SectionProps::default()),
        text_para("A second paragraph follows the first without any changes."),
    ];
    let h2 = add_hf(&mut base, false, "Second Section Header");
    base.last_section.headers.default = Some(h2);

    let mut rev = Document::new();
    rev.body = vec![
        text_para("The committee reviewed the draft agreement on Tuesday and approved the revised budget for the coming fiscal year."),
        text_para("A second paragraph follows the first without any changes."),
    ];

    let (compared, reopened) = compare_and_roundtrip(&tmp, "floor", base.clone(), &rev);
    for (label, doc) in [("in-memory", &compared), ("reopened", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // No live header text survives anywhere in the compared document.
        for id in stored_hf_ids(doc) {
            assert_part_wholly_deleted(doc, id, label);
            assert!(!live_part_text(doc, id).contains("Second Section Header"), "{label}: deleted section header must not survive as live text");
        }
        // The deleted section break is tracked on the break paragraph.
        let brk = doc.body[1].as_para().unwrap();
        assert!(brk.section.is_some() && brk.mark.del.is_some(), "{label}: section break deletion must be tracked");
    }

    // Accept All on reopened DOCX equals revised: 1 section, no headerReference, no header parts.
    let accepted = resolve_and_roundtrip(&tmp, "floor", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 1);
    assert_eq!(accepted.last_section.headers, HeaderSet::default());
    assert!(stored_hf_ids(&accepted).is_empty(), "Accept All must leave zero header/footer parts");

    // Reject All on reopened DOCX equals original: 2 sections, section 1 empty, section 2 has live header.
    let rejected = resolve_and_roundtrip(&tmp, "floor", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2);
    assert_eq!(rejected.sections()[0].1.headers, HeaderSet::default());
    let rej_h2 = rejected.last_section.headers.default.expect("Reject All restores section 2 header");
    assert_part_live(&rejected, rej_h2, "Second Section Header", "reject");
    assert_no_dangling_or_orphaned_hf(&rejected, "reject");
}

/// #6276: Deleting the final section when both sections have default, first-page, and even-page
/// headers and footers plus differing `title_page` settings preserves all 6 surviving variants and
/// `title_page`, marks all 6 deleted-section variants deleted, and round-trips Accept/Reject.
#[test]
fn deleted_final_section_preserves_surviving_headers_footers_variants_and_title_page() {
    let tmp = TempTestDir::new("wc-cmp-6276-variants");

    let mut base = Document::new();
    base.settings.even_odd_headers = true;
    let s0_hd = add_hf(&mut base, false, "S0 Default Header");
    let s0_hf = add_hf(&mut base, false, "S0 First Header");
    let s0_he = add_hf(&mut base, false, "S0 Even Header");
    let s0_fd = add_hf(&mut base, true, "S0 Default Footer");
    let s0_ff = add_hf(&mut base, true, "S0 First Footer");
    let s0_fe = add_hf(&mut base, true, "S0 Even Footer");
    let s0 = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(s0_hd), first: Some(s0_hf), even: Some(s0_he) },
        footers: HeaderSet { default: Some(s0_fd), first: Some(s0_ff), even: Some(s0_fe) },
        ..SectionProps::default()
    };
    let s1_hd = add_hf(&mut base, false, "S1 Deleted Default Header");
    let s1_hf = add_hf(&mut base, false, "S1 Deleted First Header");
    let s1_he = add_hf(&mut base, false, "S1 Deleted Even Header");
    let s1_fd = add_hf(&mut base, true, "S1 Deleted Default Footer");
    let s1_ff = add_hf(&mut base, true, "S1 Deleted First Footer");
    let s1_fe = add_hf(&mut base, true, "S1 Deleted Even Footer");
    base.body = vec![text_para("Section one body."), break_para(s0), text_para("Section two body.")];
    base.last_section = SectionProps {
        title_page: false,
        headers: HeaderSet { default: Some(s1_hd), first: Some(s1_hf), even: Some(s1_he) },
        footers: HeaderSet { default: Some(s1_fd), first: Some(s1_ff), even: Some(s1_fe) },
        ..SectionProps::default()
    };

    let mut rev = Document::new();
    rev.settings.even_odd_headers = true;
    let r0_hd = add_hf(&mut rev, false, "S0 Default Header");
    let r0_hf = add_hf(&mut rev, false, "S0 First Header");
    let r0_he = add_hf(&mut rev, false, "S0 Even Header");
    let r0_fd = add_hf(&mut rev, true, "S0 Default Footer");
    let r0_ff = add_hf(&mut rev, true, "S0 First Footer");
    let r0_fe = add_hf(&mut rev, true, "S0 Even Footer");
    rev.body = vec![text_para("Section one body."), text_para("Section two body.")];
    rev.last_section = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(r0_hd), first: Some(r0_hf), even: Some(r0_he) },
        footers: HeaderSet { default: Some(r0_fd), first: Some(r0_ff), even: Some(r0_fe) },
        ..SectionProps::default()
    };

    let (compared, reopened) = compare_and_roundtrip(&tmp, "variants", base, &rev);
    for (label, doc) in [("in-memory", &compared), ("reopened", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // Surviving section 0 parts remain completely live.
        let sec0 = doc.sections()[0].1;
        assert_part_live(doc, sec0.headers.default.unwrap(), "S0 Default Header", label);
        assert_part_live(doc, sec0.headers.first.unwrap(), "S0 First Header", label);
        assert_part_live(doc, sec0.headers.even.unwrap(), "S0 Even Header", label);
        assert_part_live(doc, sec0.footers.default.unwrap(), "S0 Default Footer", label);
        assert_part_live(doc, sec0.footers.first.unwrap(), "S0 First Footer", label);
        assert_part_live(doc, sec0.footers.even.unwrap(), "S0 Even Footer", label);
        // Deleted section 1 parts are wholly deleted (no live text).
        let last = &doc.last_section;
        for id in [last.headers.default, last.headers.first, last.headers.even, last.footers.default, last.footers.first, last.footers.even]
            .into_iter()
            .flatten()
        {
            assert_part_wholly_deleted(doc, id, label);
        }
        assert!(last.title_page, "{label}: last_section carries surviving title_page=true");
        assert!(last.fmt_change.as_ref().is_some_and(|ch| !ch.old.title_page), "{label}: sectPrChange preserves old title_page=false");
    }

    let accepted = resolve_and_roundtrip(&tmp, "variants", reopened.clone(), true);
    assert_eq!(accepted.sections().len(), 1);
    assert!(accepted.last_section.title_page, "Accept All keeps surviving section title_page=true");
    assert_no_dangling_or_orphaned_hf(&accepted, "accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 6, "Accept All keeps exactly the 6 surviving header/footer parts");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "S0 Default Header", "accept");
    assert_part_live(&accepted, accepted.last_section.headers.first.unwrap(), "S0 First Header", "accept");
    assert_part_live(&accepted, accepted.last_section.headers.even.unwrap(), "S0 Even Header", "accept");
    assert_part_live(&accepted, accepted.last_section.footers.default.unwrap(), "S0 Default Footer", "accept");
    assert_part_live(&accepted, accepted.last_section.footers.first.unwrap(), "S0 First Footer", "accept");
    assert_part_live(&accepted, accepted.last_section.footers.even.unwrap(), "S0 Even Footer", "accept");

    let rejected = resolve_and_roundtrip(&tmp, "variants", reopened, false);
    assert_eq!(rejected.sections().len(), 2);
    assert!(rejected.sections()[0].1.title_page, "Reject All restores section 0 title_page=true");
    assert!(!rejected.last_section.title_page, "Reject All restores section 1 title_page=false");
    assert_no_dangling_or_orphaned_hf(&rejected, "reject");
    assert_eq!(stored_hf_ids(&rejected).len(), 12, "Reject All restores all 12 header/footer parts");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "S1 Deleted Default Header", "reject");
    assert_part_live(&rejected, rejected.last_section.footers.even.unwrap(), "S1 Deleted Even Footer", "reject");
}

/// #6276: Deleting the FIRST section marks its own header and footer deleted when the surviving
/// second section has its own, and leaves surviving section 2 untouched.
#[test]
fn deleted_first_section_marks_own_header_footer_deleted_and_keeps_surviving() {
    let tmp = TempTestDir::new("wc-cmp-6276-first");

    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "First Section Header");
    let f0 = add_hf(&mut base, true, "First Section Footer");
    let h1 = add_hf(&mut base, false, "Second Section Header");
    let f1 = add_hf(&mut base, true, "Second Section Footer");
    let s0 = SectionProps {
        headers: HeaderSet { default: Some(h0), ..Default::default() },
        footers: HeaderSet { default: Some(f0), ..Default::default() },
        ..SectionProps::default()
    };
    base.body = vec![text_para("Intro section text."), break_para(s0), text_para("Main surviving text.")];
    base.last_section.headers.default = Some(h1);
    base.last_section.footers.default = Some(f1);

    let mut rev = Document::new();
    let rh1 = add_hf(&mut rev, false, "Second Section Header");
    let rf1 = add_hf(&mut rev, true, "Second Section Footer");
    rev.body = vec![text_para("Main surviving text.")];
    rev.last_section.headers.default = Some(rh1);
    rev.last_section.footers.default = Some(rf1);

    let (_, reopened) = compare_and_roundtrip(&tmp, "first", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "first-reopened");
    let sec0 = reopened.sections()[0].1;
    assert_part_wholly_deleted(&reopened, sec0.headers.default.unwrap(), "first-hdr");
    assert_part_wholly_deleted(&reopened, sec0.footers.default.unwrap(), "first-ftr");
    assert_part_live(&reopened, reopened.last_section.headers.default.unwrap(), "Second Section Header", "surv-hdr");
    assert_part_live(&reopened, reopened.last_section.footers.default.unwrap(), "Second Section Footer", "surv-ftr");

    let accepted = resolve_and_roundtrip(&tmp, "first", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 1);
    assert_no_dangling_or_orphaned_hf(&accepted, "first-accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 2);
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Second Section Header", "first-accept-hdr");
    assert_part_live(&accepted, accepted.last_section.footers.default.unwrap(), "Second Section Footer", "first-accept-ftr");

    let rejected = resolve_and_roundtrip(&tmp, "first", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&rejected, "first-reject");
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "First Section Header", "first-reject-h0");
    assert_part_live(&rejected, rejected.sections()[0].1.footers.default.unwrap(), "First Section Footer", "first-reject-f0");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Second Section Header", "first-reject-h1");
    assert_part_live(&rejected, rejected.last_section.footers.default.unwrap(), "Second Section Footer", "first-reject-f1");
}

/// #6276: Deleting the first section when the surviving second section inherited its header via
/// link-to-previous (`headers.default == None`) keeps the shared header live so Accept All absorbs
/// it onto the surviving section.
#[test]
fn deleted_first_section_keeps_inherited_linked_to_previous_header() {
    let tmp = TempTestDir::new("wc-cmp-6276-link-inherit");

    let mut base = Document::new();
    let shared_h = add_hf(&mut base, false, "Shared Linked Header");
    let s0 = SectionProps { headers: HeaderSet { default: Some(shared_h), ..Default::default() }, ..SectionProps::default() };
    // Section 1 has `headers.default == None` (linked to previous section 0).
    base.body = vec![text_para("Removed cover section."), break_para(s0), text_para("Surviving section body.")];

    let mut rev = Document::new();
    let rev_h = add_hf(&mut rev, false, "Shared Linked Header");
    rev.body = vec![text_para("Surviving section body.")];
    rev.last_section.headers.default = Some(rev_h);

    let (_, reopened) = compare_and_roundtrip(&tmp, "inherit", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "inherit-reopened");
    assert_part_live(&reopened, reopened.sections()[0].1.headers.default.unwrap(), "Shared Linked Header", "inherit-live");
    assert_eq!(reopened.last_section.headers.default, None, "link-to-previous stays unset until accepted");

    let accepted = resolve_and_roundtrip(&tmp, "inherit", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 1);
    assert_no_dangling_or_orphaned_hf(&accepted, "inherit-accept");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Shared Linked Header", "inherit-accept");

    let rejected = resolve_and_roundtrip(&tmp, "inherit", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2);
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "Shared Linked Header", "inherit-reject");
    assert_eq!(rejected.last_section.headers.default, None);
}

/// #6276: Deleting a middle section (3 -> 2) marks only the middle section's header deleted
/// (including when section 3 was linked to section 2 and re-links to section 1 after deletion),
/// and never leaks foreign part IDs from `revised` onto surviving breaks.
#[test]
fn deleted_middle_section_marks_only_deleted_header_and_handles_relink() {
    let tmp = TempTestDir::new("wc-cmp-6276-middle");

    // Case A: 3 independent sections -> middle section deleted.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Header Zero");
    let h1 = add_hf(&mut base, false, "Header Middle Deleted");
    let h2 = add_hf(&mut base, false, "Header Two");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    base.body = vec![text_para("Section zero."), break_para(s0), text_para("Section one."), break_para(s1), text_para("Section two.")];
    base.last_section.headers.default = Some(h2);

    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "Header Zero");
    let rh2 = add_hf(&mut rev, false, "Header Two");
    let r0 = SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("Section zero."), break_para(r0), text_para("Section two.")];
    rev.last_section.headers.default = Some(rh2);

    let (_, reopened) = compare_and_roundtrip(&tmp, "mid-indep", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "mid-indep-reopened");
    let secs = reopened.sections();
    assert_eq!(secs.len(), 3);
    assert_part_live(&reopened, secs[0].1.headers.default.unwrap(), "Header Zero", "mid-s0");
    assert_part_wholly_deleted(&reopened, secs[1].1.headers.default.unwrap(), "mid-s1");
    assert_part_live(&reopened, secs[2].1.headers.default.unwrap(), "Header Two", "mid-s2");

    let accepted = resolve_and_roundtrip(&tmp, "mid-indep", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&accepted, "mid-indep-accept");
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Header Zero", "mid-acc-s0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Header Two", "mid-acc-s1");

    let rejected = resolve_and_roundtrip(&tmp, "mid-indep", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 3);
    assert_part_live(&rejected, rejected.sections()[1].1.headers.default.unwrap(), "Header Middle Deleted", "mid-rej-s1");

    // Case B: Section 2 was linked to Section 1 (`None`), Section 1 is deleted, and in revised
    // Section 2 stays linked (`None`, now inheriting Section 0's header instead of Section 1's).
    let mut base_b = Document::new();
    let bh0 = add_hf(&mut base_b, false, "Header Zero");
    let bh1 = add_hf(&mut base_b, false, "Header One Override");
    let bs0 = SectionProps { headers: HeaderSet { default: Some(bh0), ..Default::default() }, ..SectionProps::default() };
    let bs1 = SectionProps { headers: HeaderSet { default: Some(bh1), ..Default::default() }, ..SectionProps::default() };
    base_b.body = vec![text_para("Section zero."), break_para(bs0), text_para("Section one."), break_para(bs1), text_para("Section two.")];
    // `last_section.headers.default == None` -> inherits `bh1` in `base_b`.

    let mut rev_b = Document::new();
    let rbh0 = add_hf(&mut rev_b, false, "Header Zero");
    let rbs0 = SectionProps { headers: HeaderSet { default: Some(rbh0), ..Default::default() }, ..SectionProps::default() };
    rev_b.body = vec![text_para("Section zero."), break_para(rbs0), text_para("Section two.")];
    // `last_section.headers.default == None` -> inherits `rbh0` in `rev_b`.

    let (_, reopened_b) = compare_and_roundtrip(&tmp, "mid-relink", base_b, &rev_b);
    assert_no_dangling_or_orphaned_hf(&reopened_b, "mid-relink-reopened");
    assert_part_live(&reopened_b, reopened_b.sections()[0].1.headers.default.unwrap(), "Header Zero", "relink-s0");
    assert_part_wholly_deleted(&reopened_b, reopened_b.sections()[1].1.headers.default.unwrap(), "relink-s1");
    assert_eq!(reopened_b.last_section.headers.default, None);

    let accepted_b = resolve_and_roundtrip(&tmp, "mid-relink", reopened_b.clone(), true);
    assert_eq!(accepted_b.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&accepted_b, "mid-relink-accept");
    assert_eq!(stored_hf_ids(&accepted_b).len(), 1);
    assert_part_live(&accepted_b, accepted_b.sections()[0].1.headers.default.unwrap(), "Header Zero", "relink-acc-s0");
    assert_eq!(accepted_b.last_section.headers.default, None, "Accept All leaves final section linked to section 0");

    let rejected_b = resolve_and_roundtrip(&tmp, "mid-relink", reopened_b, false);
    assert_eq!(rejected_b.sections().len(), 3);
    assert_part_live(&rejected_b, rejected_b.sections()[1].1.headers.default.unwrap(), "Header One Override", "relink-rej-s1");
    assert_eq!(rejected_b.last_section.headers.default, None);
}

/// #6276: Deleting several sections at once (both middle sections 1 & 2 out of 4, and trailing
/// sections 1 & 2 out of 3) marks every deleted section's header/footer deleted and resolves cleanly.
#[test]
fn multiple_deleted_sections_at_once_mark_all_deleted_parts() {
    let tmp = TempTestDir::new("wc-cmp-6276-multi");

    // 4 -> 2: sections 1 and 2 deleted at once.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "H0");
    let h1 = add_hf(&mut base, false, "H1 Deleted");
    let h2 = add_hf(&mut base, false, "H2 Deleted");
    let f2 = add_hf(&mut base, true, "F2 Deleted");
    let h3 = add_hf(&mut base, false, "H3");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    let s2 = SectionProps {
        headers: HeaderSet { default: Some(h2), ..Default::default() },
        footers: HeaderSet { default: Some(f2), ..Default::default() },
        ..SectionProps::default()
    };
    base.body =
        vec![text_para("Alpha."), break_para(s0), text_para("Beta."), break_para(s1), text_para("Gamma."), break_para(s2), text_para("Delta.")];
    base.last_section.headers.default = Some(h3);

    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "H0");
    let rh3 = add_hf(&mut rev, false, "H3");
    let r0 = SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("Alpha."), break_para(r0), text_para("Delta.")];
    rev.last_section.headers.default = Some(rh3);

    let (_, reopened) = compare_and_roundtrip(&tmp, "multi-4to2", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "4to2-reopened");
    let secs = reopened.sections();
    assert_eq!(secs.len(), 4);
    assert_part_live(&reopened, secs[0].1.headers.default.unwrap(), "H0", "4to2-s0");
    assert_part_wholly_deleted(&reopened, secs[1].1.headers.default.unwrap(), "4to2-s1");
    assert_part_wholly_deleted(&reopened, secs[2].1.headers.default.unwrap(), "4to2-s2-h");
    assert_part_wholly_deleted(&reopened, secs[2].1.footers.default.unwrap(), "4to2-s2-f");
    assert_part_live(&reopened, secs[3].1.headers.default.unwrap(), "H3", "4to2-s3");

    let accepted = resolve_and_roundtrip(&tmp, "multi-4to2", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 2);
    assert_eq!(stored_hf_ids(&accepted).len(), 2);
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "H0", "4to2-acc-0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "H3", "4to2-acc-1");

    let rejected = resolve_and_roundtrip(&tmp, "multi-4to2", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 4);
    assert_eq!(stored_hf_ids(&rejected).len(), 5);

    // 3 -> 1: trailing sections 1 and 2 deleted at once, keeping section 0's header.
    let mut base3 = Document::new();
    let bh0 = add_hf(&mut base3, false, "Keep Header Zero");
    let bh1 = add_hf(&mut base3, false, "Drop Header One");
    let bh2 = add_hf(&mut base3, false, "Drop Header Two");
    let bs0 = SectionProps { headers: HeaderSet { default: Some(bh0), ..Default::default() }, ..SectionProps::default() };
    let bs1 = SectionProps { headers: HeaderSet { default: Some(bh1), ..Default::default() }, ..SectionProps::default() };
    base3.body = vec![text_para("Keep A."), break_para(bs0), text_para("Keep B."), break_para(bs1), text_para("Keep C.")];
    base3.last_section.headers.default = Some(bh2);

    let mut rev1 = Document::new();
    let r1h0 = add_hf(&mut rev1, false, "Keep Header Zero");
    rev1.body = vec![text_para("Keep A."), text_para("Keep B."), text_para("Keep C.")];
    rev1.last_section.headers.default = Some(r1h0);

    let (_, reopened3) = compare_and_roundtrip(&tmp, "multi-3to1", base3.clone(), &rev1);
    assert_no_dangling_or_orphaned_hf(&reopened3, "3to1-reopened");
    assert_part_live(&reopened3, reopened3.sections()[0].1.headers.default.unwrap(), "Keep Header Zero", "3to1-s0");
    assert_part_wholly_deleted(&reopened3, reopened3.sections()[1].1.headers.default.unwrap(), "3to1-s1");
    assert_part_wholly_deleted(&reopened3, reopened3.last_section.headers.default.unwrap(), "3to1-s2");

    let accepted3 = resolve_and_roundtrip(&tmp, "multi-3to1", reopened3.clone(), true);
    assert_eq!(accepted3.plain_text(StoryRef::Body), rev1.plain_text(StoryRef::Body));
    assert_eq!(accepted3.sections().len(), 1);
    assert_eq!(stored_hf_ids(&accepted3).len(), 1);
    assert_part_live(&accepted3, accepted3.last_section.headers.default.unwrap(), "Keep Header Zero", "3to1-acc");

    let rejected3 = resolve_and_roundtrip(&tmp, "multi-3to1", reopened3, false);
    assert_eq!(rejected3.plain_text(StoryRef::Body), base3.plain_text(StoryRef::Body));
    assert_eq!(rejected3.sections().len(), 3);
    assert_eq!(stored_hf_ids(&rejected3).len(), 3);
    assert_part_live(&rejected3, rejected3.last_section.headers.default.unwrap(), "Drop Header Two", "3to1-rej");
}

/// Control test for #6276: when no section is deleted (1 -> 1 or 2 -> 2), surviving sections —
/// including a surviving final section whose header differs in `revised` — keep the original's
/// header and footer references live and untouched.
#[test]
fn surviving_final_section_keeps_original_headers_untouched_control() {
    let tmp = TempTestDir::new("wc-cmp-6276-control");

    // 1 -> 1: revised drops the header on the surviving single section.
    let mut base1 = Document::new();
    let bh = add_hf(&mut base1, false, "Original Surviving Header");
    base1.body = vec![text_para("Only paragraph.")];
    base1.last_section.headers.default = Some(bh);

    let mut rev1 = Document::new();
    rev1.body = vec![text_para("Only paragraph.")];

    let (compared1, reopened1) = compare_and_roundtrip(&tmp, "ctrl-1to1", base1, &rev1);
    for (label, doc) in [("ctrl-1to1-mem", &compared1), ("ctrl-1to1-rt", &reopened1)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let id = doc.last_section.headers.default.expect("surviving final section keeps original header ref");
        assert_part_live(doc, id, "Original Surviving Header", label);
        assert!(doc.last_section.fmt_change.is_none(), "{label}: no spurious sectPrChange on surviving final section");
    }

    // 2 -> 2: both sections survive; revised alters the final section's header and footer.
    let mut base2 = Document::new();
    let b2h0 = add_hf(&mut base2, false, "Sec 0 Original Header");
    let b2h1 = add_hf(&mut base2, false, "Sec 1 Original Header");
    let b2f1 = add_hf(&mut base2, true, "Sec 1 Original Footer");
    let s0 = SectionProps { headers: HeaderSet { default: Some(b2h0), ..Default::default() }, ..SectionProps::default() };
    base2.body = vec![text_para("Part A."), break_para(s0), text_para("Part B.")];
    base2.last_section.headers.default = Some(b2h1);
    base2.last_section.footers.default = Some(b2f1);

    let mut rev2 = Document::new();
    let r2h0 = add_hf(&mut rev2, false, "Sec 0 Original Header");
    let r2h1 = add_hf(&mut rev2, false, "Sec 1 Revised Header");
    let r0 = SectionProps { headers: HeaderSet { default: Some(r2h0), ..Default::default() }, ..SectionProps::default() };
    rev2.body = vec![text_para("Part A."), break_para(r0), text_para("Part B.")];
    rev2.last_section.headers.default = Some(r2h1);

    let (compared2, reopened2) = compare_and_roundtrip(&tmp, "ctrl-2to2", base2, &rev2);
    for (label, doc) in [("ctrl-2to2-mem", &compared2), ("ctrl-2to2-rt", &reopened2)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.sections().len(), 2);
        assert_part_live(doc, doc.sections()[0].1.headers.default.unwrap(), "Sec 0 Original Header", label);
        assert_part_live(doc, doc.last_section.headers.default.unwrap(), "Sec 1 Original Header", label);
        assert_part_live(doc, doc.last_section.footers.default.unwrap(), "Sec 1 Original Footer", label);
    }
}

/// Adds a single-paragraph header or footer story with explicit run formatting `props`.
fn add_hf_with_props(doc: &mut Document, footer: bool, text: &str, props: &CharProps) -> u32 {
    let kind = if footer { PartKind::Footer } else { PartKind::Header };
    let mut p = Paragraph::new();
    let _ = p.insert_text(0, text, props);
    doc.add_part(kind, vec![Arc::new(Block::Para(p))])
}

/// #6276 finding 1: deleting a middle owner whose header has the same words as the preceding
/// surviving owner (both with distinct formatting like bold vs plain, and with identical
/// formatting) must mark the deleted owner's header deleted and never promote it onto a following
/// inheriting survivor; Accept All keeps the survivor linked (`None`) to the surviving owner.
#[test]
fn deleted_middle_owner_with_same_header_text_keeps_inheriting_survivor_linked_to_preceding_owner() {
    let tmp = TempTestDir::new("wc-cmp-6276-middle-format");

    for (tag, middle_bold) in [("bold-vs-plain", true), ("same-format", false)] {
        let mut base = Document::new();
        let plain = CharProps::default();
        let middle_props = CharProps { bold: middle_bold.then_some(true), ..Default::default() };
        let hx = add_hf_with_props(&mut base, false, "Twin", &plain);
        let hy = add_hf_with_props(&mut base, false, "Twin", &middle_props);
        let sx = SectionProps { headers: HeaderSet { default: Some(hx), ..Default::default() }, ..SectionProps::default() };
        let sy = SectionProps { headers: HeaderSet { default: Some(hy), ..Default::default() }, ..SectionProps::default() };
        // Z has `headers.default == None` (inherits from Y in base, from X in revised).
        base.body = vec![text_para("Body X"), break_para(sx), text_para("Body Y"), break_para(sy), text_para("Body Z")];

        let mut rev = Document::new();
        let rhx = add_hf_with_props(&mut rev, false, "Twin", &plain);
        let rsx = SectionProps { headers: HeaderSet { default: Some(rhx), ..Default::default() }, ..SectionProps::default() };
        rev.body = vec![text_para("Body X"), break_para(rsx), text_para("Body Z")];

        let (_, reopened) = compare_and_roundtrip(&tmp, tag, base.clone(), &rev);
        assert_no_dangling_or_orphaned_hf(&reopened, tag);
        let secs = reopened.sections();
        assert_eq!(secs.len(), 3, "{tag}: compared keeps 3 sections");
        assert_part_live(&reopened, secs[0].1.headers.default.unwrap(), "Twin", tag);
        assert_part_wholly_deleted(&reopened, secs[1].1.headers.default.unwrap(), tag);
        assert_eq!(secs[2].1.headers.default, None, "{tag}: Z stays linked-to-previous in compared");

        let accepted = resolve_and_roundtrip(&tmp, tag, reopened.clone(), true);
        assert_eq!(accepted.body.len(), rev.body.len(), "{tag}: Accept All body paragraph count");
        assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body), "{tag}: Accept All body text");
        assert_eq!(accepted.sections().len(), 2, "{tag}: Accept All has 2 sections");
        assert_no_dangling_or_orphaned_hf(&accepted, tag);
        assert_eq!(stored_hf_ids(&accepted).len(), 1, "{tag}: Accept All retains only X's header part");
        let acc_hx = accepted.sections()[0].1.headers.default.expect("X owns header after Accept All");
        assert_part_live(&accepted, acc_hx, "Twin", tag);
        let acc_run_bold = accepted.parts.get(&acc_hx).unwrap().blocks[0].as_para().unwrap().runs[0].props.bold;
        assert_eq!(acc_run_bold, None, "{tag}: surviving header must stay plain (not bold)");
        assert_eq!(accepted.last_section.headers.default, None, "{tag}: Z must stay linked to X (no promoted ref)");

        let rejected = resolve_and_roundtrip(&tmp, tag, reopened, false);
        assert_eq!(rejected.body.len(), base.body.len(), "{tag}: Reject All body paragraph count");
        assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body), "{tag}: Reject All body text");
        assert_eq!(rejected.sections().len(), 3, "{tag}: Reject All restores 3 sections");
        assert_no_dangling_or_orphaned_hf(&rejected, tag);
        assert_eq!(stored_hf_ids(&rejected).len(), 2, "{tag}: Reject All restores both header parts");
        let rej_hy = rejected.sections()[1].1.headers.default.expect("Y owns header after Reject All");
        assert_part_live(&rejected, rej_hy, "Twin", tag);
        let rej_y_bold = rejected.parts.get(&rej_hy).unwrap().blocks[0].as_para().unwrap().runs[0].props.bold;
        assert_eq!(rej_y_bold, middle_bold.then_some(true), "{tag}: Reject All restores Y's formatting");
        assert_eq!(rejected.last_section.headers.default, None, "{tag}: Reject All restores Z inheritance");
    }
}

/// #6276 finding 3: when a section break sits directly on a non-empty body paragraph (inline
/// break), Reject All must restore the break on that exact paragraph without inserting a new empty
/// paragraph, and Accept All must absorb surviving headers while matching revised body structure
/// (both when the following section's body is deleted and when it survives).
#[test]
fn inline_section_break_deletion_restores_exact_break_placement_on_reject_and_body_on_accept() {
    let tmp = TempTestDir::new("wc-cmp-6276-inline-break");

    // Case A: inline break on "Body C" + deleted final section and its body "Body B".
    let mut base = Document::new();
    base.settings.even_odd_headers = true;
    let c_hd = add_hf(&mut base, false, "C header default");
    let c_hf = add_hf(&mut base, false, "C header first");
    let c_he = add_hf(&mut base, false, "C header even");
    let c_fd = add_hf(&mut base, true, "C footer default");
    let c_ff = add_hf(&mut base, true, "C footer first");
    let c_fe = add_hf(&mut base, true, "C footer even");
    let b_ff = add_hf(&mut base, true, "B first");
    let b_fe = add_hf(&mut base, true, "B even");
    let sec_c = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(c_hd), first: Some(c_hf), even: Some(c_he) },
        footers: HeaderSet { default: Some(c_fd), first: Some(c_ff), even: Some(c_fe) },
        ..SectionProps::default()
    };
    let mut para_c = Paragraph::with_text("Body C", CharProps::default());
    para_c.section = Some(Box::new(sec_c));
    base.body = vec![Arc::new(Block::Para(para_c)), text_para("Body B")];
    base.last_section = SectionProps {
        title_page: true,
        footers: HeaderSet { first: Some(b_ff), even: Some(b_fe), ..Default::default() },
        ..SectionProps::default()
    };

    let mut rev = Document::new();
    rev.settings.even_odd_headers = true;
    let rc_hd = add_hf(&mut rev, false, "C header default");
    let rc_hf = add_hf(&mut rev, false, "C header first");
    let rc_he = add_hf(&mut rev, false, "C header even");
    let rc_fd = add_hf(&mut rev, true, "C footer default");
    let rc_ff = add_hf(&mut rev, true, "C footer first");
    let rc_fe = add_hf(&mut rev, true, "C footer even");
    rev.body = vec![text_para("Body C")];
    rev.last_section = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(rc_hd), first: Some(rc_hf), even: Some(rc_he) },
        footers: HeaderSet { default: Some(rc_fd), first: Some(rc_ff), even: Some(rc_fe) },
        ..SectionProps::default()
    };

    let (_, reopened) = compare_and_roundtrip(&tmp, "inline-del-body", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "inline-reopened");
    assert_part_wholly_deleted(&reopened, reopened.last_section.footers.first.unwrap(), "inline-b-ff");
    assert_part_wholly_deleted(&reopened, reopened.last_section.footers.even.unwrap(), "inline-b-fe");

    let accepted = resolve_and_roundtrip(&tmp, "inline-del-body", reopened.clone(), true);
    assert_eq!(accepted.body.len(), 1, "Accept All must not manufacture a trailing empty paragraph");
    assert_eq!(accepted.body[0].as_para().unwrap().plain_text(), "Body C");
    assert!(accepted.body[0].as_para().unwrap().section.is_none());
    assert_eq!(accepted.sections().len(), 1);
    assert_no_dangling_or_orphaned_hf(&accepted, "inline-accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 6);
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "C header default", "inline-acc-hd");
    assert_part_live(&accepted, accepted.last_section.footers.even.unwrap(), "C footer even", "inline-acc-fe");

    let rejected = resolve_and_roundtrip(&tmp, "inline-del-body", reopened, false);
    assert_eq!(rejected.body.len(), 2, "Reject All must restore exact 2-paragraph body without extra empty paragraph");
    let rej_p0 = rejected.body[0].as_para().unwrap();
    let rej_p1 = rejected.body[1].as_para().unwrap();
    assert_eq!(rej_p0.plain_text(), "Body C");
    assert!(rej_p0.section.is_some(), "Reject All must keep the section break directly on 'Body C'");
    assert_eq!(rej_p1.plain_text(), "Body B");
    assert!(rej_p1.section.is_none());
    assert_no_dangling_or_orphaned_hf(&rejected, "inline-reject");
    assert_eq!(stored_hf_ids(&rejected).len(), 8);
    assert_part_live(&rejected, rejected.last_section.footers.first.unwrap(), "B first", "inline-rej-bf");
    assert_part_live(&rejected, rejected.last_section.footers.even.unwrap(), "B even", "inline-rej-be");

    // Case B: inline break removed while BOTH "Body C" and "Body B" survive as separate paragraphs.
    let mut rev_keep = rev;
    rev_keep.body = vec![text_para("Body C"), text_para("Body B")];
    let (_, reopened_keep) = compare_and_roundtrip(&tmp, "inline-keep-body", base, &rev_keep);
    let accepted_keep = resolve_and_roundtrip(&tmp, "inline-keep-body", reopened_keep.clone(), true);
    assert_eq!(accepted_keep.body.len(), 2, "Accept All keeps both surviving paragraphs separate");
    assert_eq!(accepted_keep.body[0].as_para().unwrap().plain_text(), "Body C");
    assert_eq!(accepted_keep.body[1].as_para().unwrap().plain_text(), "Body B");
    assert!(accepted_keep.body[0].as_para().unwrap().section.is_none());
    assert_eq!(accepted_keep.sections().len(), 1);
    assert_eq!(stored_hf_ids(&accepted_keep).len(), 6);

    let rejected_keep = resolve_and_roundtrip(&tmp, "inline-keep-body", reopened_keep, false);
    assert_eq!(rejected_keep.body.len(), 2, "Reject All restores 2 paragraphs with inline break");
    assert_eq!(rejected_keep.body[0].as_para().unwrap().plain_text(), "Body C");
    assert!(rejected_keep.body[0].as_para().unwrap().section.is_some());
    assert_eq!(rejected_keep.body[1].as_para().unwrap().plain_text(), "Body B");
}

/// #6276 finding 4: when the final section and its body paragraph(s) are deleted (separate break
/// paragraph), Accept All must match the revised body exactly with no trailing empty paragraph,
/// while Reject All restores the original three-paragraph structure and deleted footers.
#[test]
fn deleted_final_section_and_body_leaves_no_trailing_empty_paragraph_on_accept() {
    let tmp = TempTestDir::new("wc-cmp-6276-trailing-del");

    let mut base = Document::new();
    base.settings.even_odd_headers = true;
    let c_hd = add_hf(&mut base, false, "C header default");
    let c_hf = add_hf(&mut base, false, "C header first");
    let c_he = add_hf(&mut base, false, "C header even");
    let c_fd = add_hf(&mut base, true, "C footer default");
    let c_ff = add_hf(&mut base, true, "C footer first");
    let c_fe = add_hf(&mut base, true, "C footer even");
    let b_ff = add_hf(&mut base, true, "B first");
    let b_fe = add_hf(&mut base, true, "B even");
    let sec_c = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(c_hd), first: Some(c_hf), even: Some(c_he) },
        footers: HeaderSet { default: Some(c_fd), first: Some(c_ff), even: Some(c_fe) },
        ..SectionProps::default()
    };
    base.body = vec![text_para("Body C"), break_para(sec_c), text_para("Body B")];
    base.last_section = SectionProps {
        title_page: true,
        footers: HeaderSet { first: Some(b_ff), even: Some(b_fe), ..Default::default() },
        ..SectionProps::default()
    };

    let mut rev = Document::new();
    rev.settings.even_odd_headers = true;
    let rc_hd = add_hf(&mut rev, false, "C header default");
    let rc_hf = add_hf(&mut rev, false, "C header first");
    let rc_he = add_hf(&mut rev, false, "C header even");
    let rc_fd = add_hf(&mut rev, true, "C footer default");
    let rc_ff = add_hf(&mut rev, true, "C footer first");
    let rc_fe = add_hf(&mut rev, true, "C footer even");
    rev.body = vec![text_para("Body C")];
    rev.last_section = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(rc_hd), first: Some(rc_hf), even: Some(rc_he) },
        footers: HeaderSet { default: Some(rc_fd), first: Some(rc_ff), even: Some(rc_fe) },
        ..SectionProps::default()
    };

    let (_, reopened) = compare_and_roundtrip(&tmp, "trailing-variants", base, &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "trailing-reopened");
    assert_part_wholly_deleted(&reopened, reopened.last_section.footers.first.unwrap(), "trailing-b-ff");
    assert_part_wholly_deleted(&reopened, reopened.last_section.footers.even.unwrap(), "trailing-b-fe");

    let accepted = resolve_and_roundtrip(&tmp, "trailing-variants", reopened.clone(), true);
    assert_eq!(accepted.body.len(), 1, "Accept All must match revised body with no trailing empty paragraph");
    assert_eq!(accepted.body[0].as_para().unwrap().plain_text(), "Body C");
    assert_eq!(accepted.sections().len(), 1);
    assert_no_dangling_or_orphaned_hf(&accepted, "trailing-accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 6);

    let rejected = resolve_and_roundtrip(&tmp, "trailing-variants", reopened, false);
    assert_eq!(rejected.body.len(), 3, "Reject All restores original 3-paragraph body");
    assert_eq!(rejected.body[0].as_para().unwrap().plain_text(), "Body C");
    assert!(rejected.body[1].as_para().unwrap().is_empty() && rejected.body[1].as_para().unwrap().section.is_some());
    assert_eq!(rejected.body[2].as_para().unwrap().plain_text(), "Body B");
    assert_eq!(rejected.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&rejected, "trailing-reject");
    assert_eq!(stored_hf_ids(&rejected).len(), 8);
    assert_part_live(&rejected, rejected.last_section.footers.first.unwrap(), "B first", "trailing-rej-bf");
    assert_part_live(&rejected, rejected.last_section.footers.even.unwrap(), "B even", "trailing-rej-be");
}

/// Asserts that every paragraph in header/footer `id` has all runs and its paragraph mark marked inserted.
fn assert_part_wholly_inserted(doc: &Document, id: u32, expected: &str, label: &str) {
    let part = doc.parts.get(&id).unwrap_or_else(|| panic!("{label}: missing part {id}"));
    assert!(!part.blocks.is_empty(), "{label}: part {id} has blocks");
    for b in &part.blocks {
        let p = b.as_para().unwrap_or_else(|| panic!("{label}: expected paragraph in part {id}"));
        assert!(p.mark.ins.is_some() && p.mark.del.is_none(), "{label}: part {id} paragraph mark must carry ins only");
        assert!(p.runs.iter().all(|r| r.props.ins.is_some() && r.props.del.is_none()), "{label}: all runs in inserted part {id} must carry ins only");
    }
    assert_eq!(live_part_text(doc, id), expected, "{label}: inserted part {id} text");
}

/// #6276 finding 1 residual: when a deleted section is removed and a surviving section transitions
/// from inheriting (`None`) in `original` to an explicit header/footer slot in `revised` (both on
/// a non-final survivor and on a final survivor), Compare adopts the newly explicit revised slot as
/// wholly inserted so Accept All retains the revised explicit content and Reject All strips it back
/// to the original inherited state with zero orphans.
#[test]
fn survivor_gaining_explicit_header_on_section_deletion_roundtrips_accept_and_reject() {
    let tmp = TempTestDir::new("wc-cmp-6276-different");
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    // Case A (`different/`): A owns "A header", Y owns bold "Twin", Z inherits from Y (`None`),
    // C follows with its own header. Revised deletes Y and gives Z an explicit plain "Twin".
    let mut base = Document::new();
    let ha = add_hf_with_props(&mut base, false, "A header", &plain);
    let hy = add_hf_with_props(&mut base, false, "Twin", &bold);
    let hc = add_hf_with_props(&mut base, false, "C header default", &plain);
    let sa = SectionProps { headers: HeaderSet { default: Some(ha), ..Default::default() }, ..SectionProps::default() };
    let sy = SectionProps { headers: HeaderSet { default: Some(hy), ..Default::default() }, ..SectionProps::default() };
    let sz = SectionProps::default(); // inherits from Y
    base.body =
        vec![text_para("Body A"), break_para(sa), text_para("Body Y"), break_para(sy), text_para("Body Z"), break_para(sz), text_para("Body C")];
    base.last_section.headers.default = Some(hc);

    let mut rev = Document::new();
    let rha = add_hf_with_props(&mut rev, false, "A header", &plain);
    let rhz = add_hf_with_props(&mut rev, false, "Twin", &plain);
    let rhc = add_hf_with_props(&mut rev, false, "C header default", &plain);
    let rsa = SectionProps { headers: HeaderSet { default: Some(rha), ..Default::default() }, ..SectionProps::default() };
    let rsz = SectionProps { headers: HeaderSet { default: Some(rhz), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("Body A"), break_para(rsa), text_para("Body Z"), break_para(rsz), text_para("Body C")];
    rev.last_section.headers.default = Some(rhc);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "different-nonfinal", base.clone(), &rev);
    for (label, doc) in [("diff-mem", &compared), ("diff-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let secs = doc.sections();
        assert_eq!(secs.len(), 4, "{label}: compared keeps 4 sections");
        assert_part_live(doc, secs[0].1.headers.default.unwrap(), "A header", label);
        assert_part_wholly_deleted(doc, secs[1].1.headers.default.unwrap(), label);
        let z_hdr = secs[2].1.headers.default.expect("Z carries adopted revised header");
        assert_part_wholly_inserted(doc, z_hdr, "Twin", label);
        assert_eq!(doc.parts.get(&z_hdr).unwrap().blocks[0].as_para().unwrap().runs[0].props.bold, None, "{label}: Z's header is plain");
        assert_part_live(doc, secs[3].1.headers.default.unwrap(), "C header default", label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "different-nonfinal", reopened.clone(), true);
    assert_eq!(accepted.body.len(), rev.body.len(), "Accept All body length matches revised");
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 3);
    assert_no_dangling_or_orphaned_hf(&accepted, "diff-accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 3, "Accept All retains A, Z, and C headers");
    let acc_secs = accepted.sections();
    assert_part_live(&accepted, acc_secs[0].1.headers.default.unwrap(), "A header", "diff-acc-a");
    let acc_z = acc_secs[1].1.headers.default.expect("Accept All gives Z an explicit header");
    assert_part_live(&accepted, acc_z, "Twin", "diff-acc-z");
    assert_eq!(accepted.parts.get(&acc_z).unwrap().blocks[0].as_para().unwrap().runs[0].props.bold, None, "Z's accepted header stays plain");
    assert_part_live(&accepted, acc_secs[2].1.headers.default.unwrap(), "C header default", "diff-acc-c");

    let rejected = resolve_and_roundtrip(&tmp, "different-nonfinal", reopened, false);
    assert_eq!(rejected.body.len(), base.body.len(), "Reject All body length matches original");
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 4);
    assert_no_dangling_or_orphaned_hf(&rejected, "diff-reject");
    assert_eq!(stored_hf_ids(&rejected).len(), 3, "Reject All strips Z's adopted header and restores A, Y, C");
    let rej_secs = rejected.sections();
    assert_part_live(&rejected, rej_secs[0].1.headers.default.unwrap(), "A header", "diff-rej-a");
    let rej_y = rej_secs[1].1.headers.default.expect("Reject All restores Y header");
    assert_part_live(&rejected, rej_y, "Twin", "diff-rej-y");
    assert_eq!(rejected.parts.get(&rej_y).unwrap().blocks[0].as_para().unwrap().runs[0].props.bold, Some(true), "Y's rejected header stays bold");
    assert_eq!(rej_secs[2].1.headers.default, None, "Reject All restores Z's inherited state");
    assert_part_live(&rejected, rej_secs[3].1.headers.default.unwrap(), "C header default", "diff-rej-c");

    // Case B: final survivor (`last_section`) transitions from inherited (`None`) to explicit.
    let mut base_f = Document::new();
    let f_ha = add_hf_with_props(&mut base_f, false, "A header", &plain);
    let f_hy = add_hf_with_props(&mut base_f, false, "Twin", &bold);
    let f_sa = SectionProps { headers: HeaderSet { default: Some(f_ha), ..Default::default() }, ..SectionProps::default() };
    let f_sy = SectionProps { headers: HeaderSet { default: Some(f_hy), ..Default::default() }, ..SectionProps::default() };
    base_f.body = vec![text_para("Body A"), break_para(f_sa), text_para("Body Y"), break_para(f_sy), text_para("Body Z")];
    // `base_f.last_section.headers.default == None` (inherits from Y).

    let mut rev_f = Document::new();
    let rf_ha = add_hf_with_props(&mut rev_f, false, "A header", &plain);
    let rf_hz = add_hf_with_props(&mut rev_f, false, "Twin", &plain);
    let rf_sa = SectionProps { headers: HeaderSet { default: Some(rf_ha), ..Default::default() }, ..SectionProps::default() };
    rev_f.body = vec![text_para("Body A"), break_para(rf_sa), text_para("Body Z")];
    rev_f.last_section.headers.default = Some(rf_hz);

    let (_, reopened_f) = compare_and_roundtrip(&tmp, "different-final", base_f.clone(), &rev_f);
    assert_no_dangling_or_orphaned_hf(&reopened_f, "diff-final-rt");
    assert_part_wholly_deleted(&reopened_f, reopened_f.sections()[1].1.headers.default.unwrap(), "diff-final-y");
    assert_part_wholly_inserted(&reopened_f, reopened_f.last_section.headers.default.unwrap(), "Twin", "diff-final-z");

    let acc_f = resolve_and_roundtrip(&tmp, "different-final", reopened_f.clone(), true);
    assert_eq!(acc_f.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&acc_f, "diff-final-acc");
    assert_part_live(&acc_f, acc_f.sections()[0].1.headers.default.unwrap(), "A header", "diff-final-acc-a");
    let acc_fz = acc_f.last_section.headers.default.expect("final survivor keeps newly explicit header");
    assert_part_live(&acc_f, acc_fz, "Twin", "diff-final-acc-z");
    assert_eq!(acc_f.parts.get(&acc_fz).unwrap().blocks[0].as_para().unwrap().runs[0].props.bold, None);

    let rej_f = resolve_and_roundtrip(&tmp, "different-final", reopened_f, false);
    assert_eq!(rej_f.sections().len(), 3);
    assert_no_dangling_or_orphaned_hf(&rej_f, "diff-final-rej");
    assert_eq!(rej_f.last_section.headers.default, None, "Reject All restores final survivor inheritance");
    assert_part_live(&rej_f, rej_f.sections()[1].1.headers.default.unwrap(), "Twin", "diff-final-rej-y");
}

/// Builds a single-row, two-column table block with the given column grid widths and cell texts.
fn two_col_table_block(grid: Vec<f32>, left: &str, right: &str) -> Arc<Block> {
    let row = wordcraft_doc::table::Row {
        cells: vec![wordcraft_doc::table::Cell::with_text(left), wordcraft_doc::table::Cell::with_text(right)],
        ..Default::default()
    };
    Arc::new(Block::Table(wordcraft_doc::table::Table { grid, rows: vec![row], ..Default::default() }))
}

/// #6276 finding 1 (memory/cost): 2,000 sections inheriting one large header must build its
/// signature once per part ID (never once per section) and share one interned signature ID across
/// every inheriting section.
#[test]
fn inherited_header_signatures_built_once_per_part_across_many_sections() {
    let large_text = "Header content repeated across many sections. ".repeat(6_000); // ~276 KiB
    let make_many_sections = |count: usize| -> Document {
        let mut doc = Document::new();
        let hdr = add_hf(&mut doc, false, &large_text);
        let first_sec = SectionProps { headers: HeaderSet { default: Some(hdr), ..Default::default() }, ..SectionProps::default() };
        let mut body = Vec::with_capacity(count);
        body.push(break_para(first_sec));
        for _ in 1..count.saturating_sub(1) {
            body.push(break_para(SectionProps::default()));
        }
        body.push(text_para("Final body paragraph."));
        doc.body = body;
        doc
    };

    let orig = make_many_sections(2_000);
    let rev = make_many_sections(1_999);
    let stats = super::super::compare::test_section_sig_stats(&orig, &rev, false);
    assert_eq!(stats.orig_eff_sigs.len(), 2_000);
    assert_eq!(stats.rev_eff_sigs.len(), 1_999);
    assert_eq!(stats.built_parts, 2, "must build at most one signature per referenced part ID per side");
    assert_eq!(stats.unique_sigs, 1, "identical large headers on both sides must deduplicate to one interned ID");
    let expected = [Some(0), None, None, None, None, None];
    assert!(stats.orig_eff_sigs.iter().all(|s| *s == expected));
    assert!(stats.rev_eff_sigs.iter().all(|s| *s == expected));

    // When revised has no header parts at all, only original's single header is built once.
    let mut plain_rev = Document::new();
    plain_rev.body = vec![text_para("Final body paragraph.")];
    let stats_one = super::super::compare::test_section_sig_stats(&orig, &plain_rev, false);
    assert_eq!(stats_one.built_parts, 1);
    assert_eq!(stats_one.unique_sigs, 1);
}

/// Differential check for signature interning: interned `HfSigId` equality must match direct
/// `hf_part_signature` equality across plain text, bold formatting, table grids, and absent slots.
#[test]
fn interned_header_signatures_match_direct_equality_across_variants() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    let mut orig = Document::new();
    let o_plain = add_hf_with_props(&mut orig, false, "Twin", &plain);
    let o_bold = add_hf_with_props(&mut orig, false, "Twin", &bold);
    let o_tbl_a = orig.add_part(PartKind::Header, vec![two_col_table_block(vec![100.0, 200.0], "L", "R")]);
    let o_tbl_b = orig.add_part(PartKind::Header, vec![two_col_table_block(vec![150.0, 150.0], "L", "R")]);
    orig.body = vec![
        break_para(SectionProps { headers: HeaderSet { default: Some(o_plain), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(o_bold), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(o_tbl_a), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(o_tbl_b), ..Default::default() }, ..Default::default() }),
        text_para("End"),
    ];

    let mut rev = Document::new();
    let r_plain = add_hf_with_props(&mut rev, false, "Twin", &plain);
    let r_tbl_b = rev.add_part(PartKind::Header, vec![two_col_table_block(vec![150.0, 150.0], "L", "R")]);
    rev.body = vec![
        break_para(SectionProps { headers: HeaderSet { default: Some(r_plain), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(r_tbl_b), ..Default::default() }, ..Default::default() }),
        text_para("End"),
    ];

    let stats = super::super::compare::test_section_sig_stats(&orig, &rev, true);
    assert!(stats.direct_eq_matches_interned, "interned ID equality must match direct signature equality");
    assert_eq!(stats.orig_eff_sigs[0][0], stats.rev_eff_sigs[0][0], "matching plain headers share an ID");
    assert_ne!(stats.orig_eff_sigs[1][0], stats.rev_eff_sigs[0][0], "bold vs plain headers get distinct IDs");
    assert_ne!(stats.orig_eff_sigs[2][0], stats.rev_eff_sigs[1][0], "tables with different column grids get distinct IDs");
    assert_eq!(stats.orig_eff_sigs[3][0], stats.rev_eff_sigs[1][0], "tables with identical column grids share an ID");
}

/// #6276: When a header table's column grid (`t.grid`) changes on an explicit revised header after
/// deleting the previous owner section, signatures must differ so Compare adopts the revised part
/// (Accept All gets the new column widths; Reject All restores the old column widths).
#[test]
fn header_table_grid_width_change_adopts_revised_header_on_deleted_owner() {
    let tmp = TempTestDir::new("wc-cmp-6276-hf-table-grid");

    let mut base = Document::new();
    let old_hdr = base.add_part(PartKind::Header, vec![two_col_table_block(vec![100.0, 200.0], "Left", "Right")]);
    let s0 = SectionProps { headers: HeaderSet { default: Some(old_hdr), ..Default::default() }, ..SectionProps::default() };
    // Section 1 inherits `old_hdr` via link-to-previous (`headers.default == None`).
    base.body = vec![text_para("Removed cover."), break_para(s0), text_para("Surviving body.")];

    let mut rev = Document::new();
    let new_hdr = rev.add_part(PartKind::Header, vec![two_col_table_block(vec![150.0, 150.0], "Left", "Right")]);
    rev.body = vec![text_para("Surviving body.")];
    rev.last_section.headers.default = Some(new_hdr);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "hf-grid", base.clone(), &rev);
    for (label, doc) in [("grid-mem", &compared), ("grid-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.sections().len(), 2, "{label}: compared retains 2 sections");
        let old_id = doc.sections()[0].1.headers.default.expect("deleted section keeps original table header");
        let new_id = doc.last_section.headers.default.expect("surviving section adopts revised table header");
        assert_ne!(old_id, new_id, "{label}: revised grid header must be adopted as a distinct part");
        let old_tbl = match &*doc.parts.get(&old_id).unwrap().blocks[0] {
            Block::Table(t) => t,
            _ => panic!("{label}: expected table in old header"),
        };
        assert_eq!(old_tbl.grid, vec![100.0, 200.0], "{label}: old header retains original grid");
        let new_tbl = match &*doc.parts.get(&new_id).unwrap().blocks[0] {
            Block::Table(t) => t,
            _ => panic!("{label}: expected table in new header"),
        };
        assert_eq!(new_tbl.grid, vec![150.0, 150.0], "{label}: adopted header carries revised grid");
    }

    let accepted = resolve_and_roundtrip(&tmp, "hf-grid", reopened.clone(), true);
    assert_eq!(accepted.sections().len(), 1);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_no_dangling_or_orphaned_hf(&accepted, "grid-acc");
    let acc_id = accepted.last_section.headers.default.expect("Accept All keeps revised table header");
    let acc_tbl = match &*accepted.parts.get(&acc_id).unwrap().blocks[0] {
        Block::Table(t) => t,
        _ => panic!("expected table in accepted header"),
    };
    assert_eq!(acc_tbl.grid, vec![150.0, 150.0], "Accept All must keep revised column widths");

    let rejected = resolve_and_roundtrip(&tmp, "hf-grid", reopened, false);
    assert_eq!(rejected.sections().len(), 2);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_no_dangling_or_orphaned_hf(&rejected, "grid-rej");
    assert_eq!(rejected.last_section.headers.default, None, "Reject All restores inherited final section");
    let rej_id = rejected.sections()[0].1.headers.default.expect("Reject All restores original table header");
    let rej_tbl = match &*rejected.parts.get(&rej_id).unwrap().blocks[0] {
        Block::Table(t) => t,
        _ => panic!("expected table in rejected header"),
    };
    assert_eq!(rej_tbl.grid, vec![100.0, 200.0], "Reject All must restore original column widths");
}

/// #6276 finding 2: moving an inline section break from paragraph A to paragraph B (and adding an
/// inline section break to an existing paragraph) must track the added break as an insertion, count
/// a change, and reproduce revised on Accept All and original on Reject All.
#[test]
fn moved_and_added_inline_section_break_roundtrips_accept_and_reject() {
    let tmp = TempTestDir::new("wc-cmp-6276-moved-inline");

    // Case A: inline section break moves from paragraph A to paragraph B.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Section Zero Header");
    let h1 = add_hf(&mut base, false, "Section One Header");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let mut pa = Paragraph::with_text("Alpha", CharProps::default());
    pa.section = Some(Box::new(s0));
    base.body = vec![Arc::new(Block::Para(pa)), text_para("Beta"), text_para("Gamma")];
    base.last_section.headers.default = Some(h1);

    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "Section Zero Header");
    let rh1 = add_hf(&mut rev, false, "Section One Header");
    let rs0 = SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..SectionProps::default() };
    let mut pb = Paragraph::with_text("Beta", CharProps::default());
    pb.section = Some(Box::new(rs0));
    rev.body = vec![text_para("Alpha"), Arc::new(Block::Para(pb)), text_para("Gamma")];
    rev.last_section.headers.default = Some(rh1);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "moved", base.clone(), &rev);
    for (label, doc) in [("moved-mem", &compared), ("moved-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // The added break on Beta must be tracked (carried on an inserted separator paragraph).
        assert!(
            doc.body.iter().any(|b| b.as_para().is_some_and(|p| p.is_empty() && p.section.is_some() && p.mark.ins.is_some())),
            "{label}: added inline section break must be tracked with ins"
        );
    }

    let accepted = resolve_and_roundtrip(&tmp, "moved", reopened.clone(), true);
    assert_eq!(accepted.body.len(), 3, "Accept All preserves 3-paragraph body");
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 2, "Accept All has 2 sections");
    assert!(accepted.body[0].as_para().unwrap().section.is_none(), "Accept All removes break from Alpha");
    assert!(accepted.body[1].as_para().unwrap().section.is_some(), "Accept All places break on Beta");
    assert!(accepted.body[2].as_para().unwrap().section.is_none(), "Gamma has no break");
    assert_no_dangling_or_orphaned_hf(&accepted, "moved-acc");
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Section Zero Header", "moved-acc-h0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Section One Header", "moved-acc-h1");

    let rejected = resolve_and_roundtrip(&tmp, "moved", reopened, false);
    assert_eq!(rejected.body.len(), 3, "Reject All preserves 3-paragraph body");
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2, "Reject All restores 2 sections (not 3)");
    assert!(rejected.body[0].as_para().unwrap().section.is_some(), "Reject All restores break on Alpha");
    assert!(rejected.body[1].as_para().unwrap().section.is_none(), "Reject All removes added break from Beta");
    assert!(rejected.body[2].as_para().unwrap().section.is_none(), "Gamma has no break");
    assert_no_dangling_or_orphaned_hf(&rejected, "moved-rej");
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "Section Zero Header", "moved-rej-h0");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Section One Header", "moved-rej-h1");

    // Case B: adding an inline section break to the sole (trailing) paragraph counts a change and
    // round-trips both Accept All and Reject All without leaving a stray empty paragraph.
    let mut base_add = Document::new();
    base_add.body = vec![text_para("Only")];

    let mut rev_add = Document::new();
    let mut p_only = Paragraph::with_text("Only", CharProps::default());
    p_only.section = Some(Box::new(SectionProps::default()));
    rev_add.body = vec![Arc::new(Block::Para(p_only))];

    let rev_add_path = tmp.path("add-inline-rev.docx");
    crate::io::save_path(&rev_add_path, &rev_add).unwrap();
    let mut s = Session::new(base_add.clone());
    let res = s.run("review.compare", &json!({"path": rev_add_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert!(res["changes"].as_u64().unwrap_or(0) >= 1, "adding an inline section break must count as a change");

    let cmp_path = tmp.path("add-inline-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened_add = crate::io::open_path(&cmp_path).unwrap();

    let acc_add = resolve_and_roundtrip(&tmp, "add-inline", reopened_add.clone(), true);
    assert_eq!(acc_add.body.len(), 1);
    assert_eq!(acc_add.body[0].as_para().unwrap().plain_text(), "Only");
    assert!(acc_add.body[0].as_para().unwrap().section.is_some(), "Accept All keeps added break on Only");
    assert_eq!(acc_add.sections().len(), 2);

    let rej_add = resolve_and_roundtrip(&tmp, "add-inline", reopened_add, false);
    assert_eq!(rej_add.body.len(), 1);
    assert_eq!(rej_add.body[0].as_para().unwrap().plain_text(), "Only");
    assert!(rej_add.body[0].as_para().unwrap().section.is_none(), "Reject All removes added break from Only");
    assert_eq!(rej_add.sections().len(), 1);
}

/// #6276: Final-section `sectPrChange` recorded when the original final section is deleted must
/// honour `formatting: false` (no `fmt_change` or `Format` revision) while continuing to track it
/// when `formatting: true`.
#[test]
fn deleted_final_section_respects_formatting_option_for_sect_pr_change() {
    let tmp = TempTestDir::new("wc-cmp-6276-sectpr-fmt-opt");

    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Keep Header");
    let h1 = add_hf(&mut base, false, "Drop Header");
    let s0 = SectionProps { title_page: true, headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    base.body = vec![text_para("Section one."), break_para(s0), text_para("Section two.")];
    base.last_section = SectionProps { title_page: false, headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };

    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "Keep Header");
    rev.body = vec![text_para("Section one."), text_para("Section two.")];
    rev.last_section = SectionProps { title_page: true, headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..SectionProps::default() };

    let rev_path = tmp.path("sectpr-fmt-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    // With formatting: false, no sectPrChange or Format revision is recorded.
    let mut s_off = Session::new(base.clone());
    s_off.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "formatting": false, "showIn": "new"})).unwrap();
    assert!(s_off.doc.last_section.fmt_change.is_none(), "formatting:false must not record final-section sectPrChange");
    assert!(!s_off.doc.revisions.iter().any(|r| r.kind == RevisionKind::Format), "formatting:false must not create a Format revision");
    assert!(s_off.doc.last_section.title_page, "last_section still adopts surviving title_page=true");
    assert_part_wholly_deleted(&s_off.doc, s_off.doc.last_section.headers.default.unwrap(), "fmt-off-drop");
    let acc_off = resolve_and_roundtrip(&tmp, "fmt-off", s_off.doc, true);
    assert_eq!(acc_off.sections().len(), 1);
    assert!(acc_off.last_section.title_page);
    assert_part_live(&acc_off, acc_off.last_section.headers.default.unwrap(), "Keep Header", "fmt-off-acc");

    // With formatting: true, sectPrChange is recorded and round-trips Accept/Reject.
    let (_, reopened_on) = compare_and_roundtrip(&tmp, "fmt-on", base, &rev);
    assert!(reopened_on.last_section.fmt_change.as_ref().is_some_and(|ch| !ch.old.title_page));
    assert!(reopened_on.revisions.iter().any(|r| r.kind == RevisionKind::Format));
    let acc_on = resolve_and_roundtrip(&tmp, "fmt-on", reopened_on.clone(), true);
    assert!(acc_on.last_section.title_page);
    let rej_on = resolve_and_roundtrip(&tmp, "fmt-on", reopened_on, false);
    assert!(!rej_on.last_section.title_page);
}

/// #6276: Empty-break reconciliation must never move a live break across a surviving content
/// block (keeping the live break before `B` on Accept All both when section 0 keeps its own
/// existing header and when section 0 gains `"Header One"` from `None`), while still swapping
/// adjacent empty breaks within the same surviving-block gap when only deleted text sits between
/// them.
#[test]
fn empty_break_repair_preserves_live_break_position_relative_to_surviving_blocks() {
    let tmp = TempTestDir::new("wc-cmp-6276-empty-break-pos");

    // Case A1: surviving paragraph B sits between break(H0) and break(H1), and revised puts H1 on
    // the break before B (giving score-only alignment an incentive to pair section 1 instead of
    // section 0). The topology constraint keeps the break before B live; because section 0 already
    // owns an explicit header (`headersFooters` diffing of existing headers is not yet honoured),
    // "Header Zero" stays live through Accept All rather than being marked deleted and emptied.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Header Zero");
    let h1 = add_hf(&mut base, false, "Header One");
    let h2 = add_hf(&mut base, false, "Header Two");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    base.body = vec![text_para("A"), break_para(s0), text_para("B"), break_para(s1), text_para("C")];
    base.last_section.headers.default = Some(h2);

    let mut rev = Document::new();
    let rh1 = add_hf(&mut rev, false, "Header One");
    let rh2 = add_hf(&mut rev, false, "Header Two");
    let r0 = SectionProps { headers: HeaderSet { default: Some(rh1), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("A"), break_para(r0), text_para("B"), text_para("C")];
    rev.last_section.headers.default = Some(rh2);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "keep-pos", base.clone(), &rev);
    for (label, doc) in [("pos-mem", &compared), ("pos-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.body.len(), 5);
        assert!(doc.body[1].as_para().unwrap().mark.del.is_none(), "{label}: break before B must remain live");
        assert!(doc.body[3].as_para().unwrap().mark.del.is_some(), "{label}: break after B must remain deleted");
        assert_part_live(doc, doc.sections()[0].1.headers.default.unwrap(), "Header Zero", label);
        assert_part_wholly_deleted(doc, doc.sections()[1].1.headers.default.unwrap(), label);
        assert_part_live(doc, doc.last_section.headers.default.unwrap(), "Header Two", label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "keep-pos", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "pos-acc");
    assert_eq!(accepted.sections().len(), 2, "Accept All has 2 sections");
    assert_eq!(accepted.body.len(), 4, "Accept All body is [A, break, B, C]");
    assert_eq!(accepted.body[0].as_para().unwrap().plain_text(), "A");
    assert!(
        accepted.body[1].as_para().unwrap().is_empty() && accepted.body[1].as_para().unwrap().section.is_some(),
        "Accept All must end the first section before B"
    );
    assert_eq!(accepted.body[2].as_para().unwrap().plain_text(), "B");
    assert!(accepted.body[2].as_para().unwrap().section.is_none());
    assert_eq!(accepted.body[3].as_para().unwrap().plain_text(), "C");
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Header Zero", "pos-acc-h0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Header Two", "pos-acc-h2");

    let rejected = resolve_and_roundtrip(&tmp, "keep-pos", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "pos-rej");
    assert_eq!(rejected.sections().len(), 3, "Reject All restores all 3 sections");
    assert_eq!(rejected.body.len(), 5);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "Header Zero", "pos-rej-h0");
    assert_part_live(&rejected, rejected.sections()[1].1.headers.default.unwrap(), "Header One", "pos-rej-h1");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Header Two", "pos-rej-h2");

    // Case B: only deleted text ("Middle") sits between break(H0) and break(H1), so swapping
    // within that gap preserves exact live break position and keeps H1 live.
    let mut base_gap = Document::new();
    let gh0 = add_hf(&mut base_gap, false, "Header Zero");
    let gh1 = add_hf(&mut base_gap, false, "Header One");
    let gh2 = add_hf(&mut base_gap, false, "Header Two");
    let gs0 = SectionProps { headers: HeaderSet { default: Some(gh0), ..Default::default() }, ..SectionProps::default() };
    let gs1 = SectionProps { headers: HeaderSet { default: Some(gh1), ..Default::default() }, ..SectionProps::default() };
    base_gap.body = vec![text_para("Intro"), break_para(gs0), text_para("Middle"), break_para(gs1), text_para("End")];
    base_gap.last_section.headers.default = Some(gh2);

    let mut rev_gap = Document::new();
    let rgh1 = add_hf(&mut rev_gap, false, "Header One");
    let rgh2 = add_hf(&mut rev_gap, false, "Header Two");
    let gr0 = SectionProps { headers: HeaderSet { default: Some(rgh1), ..Default::default() }, ..SectionProps::default() };
    rev_gap.body = vec![text_para("New"), break_para(gr0), text_para("End")];
    rev_gap.last_section.headers.default = Some(rgh2);

    let (_, reopened_gap) = compare_and_roundtrip(&tmp, "same-gap", base_gap.clone(), &rev_gap);
    assert_no_dangling_or_orphaned_hf(&reopened_gap, "same-gap-rt");
    assert_part_wholly_deleted(&reopened_gap, reopened_gap.sections()[0].1.headers.default.unwrap(), "same-gap-h0");
    assert_part_live(&reopened_gap, reopened_gap.sections()[1].1.headers.default.unwrap(), "Header One", "same-gap-h1");
    assert_part_live(&reopened_gap, reopened_gap.last_section.headers.default.unwrap(), "Header Two", "same-gap-h2");

    let acc_gap = resolve_and_roundtrip(&tmp, "same-gap", reopened_gap.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_gap, "same-gap-acc");
    assert_eq!(acc_gap.sections().len(), 2);
    assert_eq!(acc_gap.body.len(), 3);
    assert_eq!(acc_gap.body[0].as_para().unwrap().plain_text(), "New");
    assert!(acc_gap.body[1].as_para().unwrap().is_empty() && acc_gap.body[1].as_para().unwrap().section.is_some());
    assert_eq!(acc_gap.body[2].as_para().unwrap().plain_text(), "End");
    assert_part_live(&acc_gap, acc_gap.sections()[0].1.headers.default.unwrap(), "Header One", "same-gap-acc-h1");
    assert_part_live(&acc_gap, acc_gap.last_section.headers.default.unwrap(), "Header Two", "same-gap-acc-h2");

    let rej_gap = resolve_and_roundtrip(&tmp, "same-gap", reopened_gap, false);
    assert_no_dangling_or_orphaned_hf(&rej_gap, "same-gap-rej");
    assert_eq!(rej_gap.sections().len(), 3);
    assert_eq!(rej_gap.plain_text(StoryRef::Body), base_gap.plain_text(StoryRef::Body));
    assert_part_live(&rej_gap, rej_gap.sections()[0].1.headers.default.unwrap(), "Header Zero", "same-gap-rej-h0");
}

/// #6276 (PR #8096 thread 6): When section 0 starts with no explicit header (`None`), section 1
/// owns `"Header One"`, and revised gives the break before surviving paragraph `B` explicit
/// `"Header One"`, score-only alignment still prefers section 1 over section 0, yet the topology
/// constraint keeps the break before `B` live, adopts `"Header One"` onto section 0, and Accept
/// All agrees with revised on BOTH break position and header text (`"Header One"`, `"Header Two"`).
#[test]
fn empty_break_repair_adopts_gained_header_without_crossing_surviving_block() {
    let tmp = TempTestDir::new("wc-cmp-6276-empty-break-pos-gain");

    let mut base = Document::new();
    let h1 = add_hf(&mut base, false, "Header One");
    let h2 = add_hf(&mut base, false, "Header Two");
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    base.body = vec![text_para("A"), break_para(SectionProps::default()), text_para("B"), break_para(s1), text_para("C")];
    base.last_section.headers.default = Some(h2);

    let mut rev = Document::new();
    let rh1 = add_hf(&mut rev, false, "Header One");
    let rh2 = add_hf(&mut rev, false, "Header Two");
    let r0 = SectionProps { headers: HeaderSet { default: Some(rh1), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("A"), break_para(r0), text_para("B"), text_para("C")];
    rev.last_section.headers.default = Some(rh2);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "keep-pos-gain", base.clone(), &rev);
    for (label, doc) in [("pos-gain-mem", &compared), ("pos-gain-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.body.len(), 5);
        assert!(doc.body[1].as_para().unwrap().mark.del.is_none(), "{label}: break before B must remain live");
        assert!(doc.body[3].as_para().unwrap().mark.del.is_some(), "{label}: break after B must remain deleted");
        assert_part_wholly_inserted(doc, doc.sections()[0].1.headers.default.unwrap(), "Header One", label);
        assert_part_wholly_deleted(doc, doc.sections()[1].1.headers.default.unwrap(), label);
        assert_part_live(doc, doc.last_section.headers.default.unwrap(), "Header Two", label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "keep-pos-gain", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "pos-gain-acc");
    assert_eq!(accepted.sections().len(), 2);
    assert_eq!(accepted.body.len(), 4);
    assert!(accepted.body[1].as_para().unwrap().is_empty() && accepted.body[1].as_para().unwrap().section.is_some());
    assert_eq!(accepted.body[2].as_para().unwrap().plain_text(), "B");
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Header One", "pos-gain-acc-h0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Header Two", "pos-gain-acc-h2");

    let rejected = resolve_and_roundtrip(&tmp, "keep-pos-gain", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "pos-gain-rej");
    assert_eq!(rejected.sections().len(), 3);
    assert_eq!(rejected.body.len(), 5);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections()[0].1.headers.default, None, "Reject All restores section 0 with no header");
    assert_part_live(&rejected, rejected.sections()[1].1.headers.default.unwrap(), "Header One", "pos-gain-rej-h1");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Header Two", "pos-gain-rej-h2");
}

/// #6276: Comparing `Cover / empty break / Keep` (where only the original final section owns a
/// header) against plain text `"Keep"` must ignore revised section formatting during alignment so
/// `"Keep"` matches the final section and keeps its header live through Accept All and Reject All.
#[test]
fn plain_text_compare_preserves_surviving_final_section_header_over_headerless_cover() {
    let tmp = TempTestDir::new("wc-cmp-6276-plain-text");

    let mut base = Document::new();
    let keep_hdr = add_hf(&mut base, false, "Keep Section Header");
    base.body = vec![text_para("Cover"), break_para(SectionProps::default()), text_para("Keep")];
    base.last_section.headers.default = Some(keep_hdr);

    let mut s = Session::new(base.clone());
    s.run("review.compare", &json!({"text": "Keep", "showIn": "new"})).unwrap();
    let cmp_path = tmp.path("plain-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();

    for (label, doc) in [("plain-mem", &s.doc), ("plain-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let h_id = doc.last_section.headers.default.expect("surviving final section keeps its header");
        assert_part_live(doc, h_id, "Keep Section Header", label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "plain", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "plain-acc");
    assert_eq!(accepted.sections().len(), 1);
    assert_eq!(accepted.plain_text(StoryRef::Body), "Keep");
    let acc_h = accepted.last_section.headers.default.expect("Accept All retains surviving final section header");
    assert_part_live(&accepted, acc_h, "Keep Section Header", "plain-acc");

    let rejected = resolve_and_roundtrip(&tmp, "plain", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "plain-rej");
    assert_eq!(rejected.sections().len(), 2);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections()[0].1.headers, HeaderSet::default());
    let rej_h = rejected.last_section.headers.default.expect("Reject All restores final section header");
    assert_part_live(&rejected, rej_h, "Keep Section Header", "plain-rej");
}

/// #6276 (PR #8096 thread 1): An inserted section break in `revised` must NOT dissolve the
/// break-position constraints on surviving original-carried breaks.
///
/// Covers:
/// - Case A: `A / empty(H0) / B / empty(H1) / X / empty(H2) / C (H3)` vs
///   `A / empty(H1) / B + inline break(H2) / C (H3)` keeps `empty(H0)` before `B` live with `H0`
///   live (never marking `H0` deleted while its break stays live) and strips `H1`/`H2` cleanly.
/// - Case B: an inserted break BEFORE original section 0 still keeps original section 0's break
///   and header live.
/// - Case C: a moved inline break with a deleted cover section (`Cover / empty(H_cover) /
///   Alpha + inline(H0) / Beta / Gamma (H1)` vs `Alpha / Beta + inline(H0) / Gamma (H1)`) deletes
///   `H_cover` and keeps `H0` live so Accept All absorbs `H0` onto `Beta`'s break.
#[test]
fn inserted_break_preserves_surviving_break_position_constraints() {
    let tmp = TempTestDir::new("wc-cmp-6276-inserted-break-constraint");

    // Case A: original has 4 sections, revised deletes X + 2 empty breaks and adds inline break on B.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Header Zero");
    let h1 = add_hf(&mut base, false, "Header One");
    let h2 = add_hf(&mut base, false, "Header Two");
    let h3 = add_hf(&mut base, false, "Header Three");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    let s2 = SectionProps { headers: HeaderSet { default: Some(h2), ..Default::default() }, ..SectionProps::default() };
    base.body = vec![text_para("A"), break_para(s0), text_para("B"), break_para(s1), text_para("X"), break_para(s2), text_para("C")];
    base.last_section.headers.default = Some(h3);

    let mut rev = Document::new();
    let rh1 = add_hf(&mut rev, false, "Header One");
    let rh2 = add_hf(&mut rev, false, "Header Two");
    let rh3 = add_hf(&mut rev, false, "Header Three");
    let rs0 = SectionProps { headers: HeaderSet { default: Some(rh1), ..Default::default() }, ..SectionProps::default() };
    let rs1 = SectionProps { headers: HeaderSet { default: Some(rh2), ..Default::default() }, ..SectionProps::default() };
    let mut pb = Paragraph::with_text("B", CharProps::default());
    pb.section = Some(Box::new(rs1));
    rev.body = vec![text_para("A"), break_para(rs0), Arc::new(Block::Para(pb)), text_para("C")];
    rev.last_section.headers.default = Some(rh3);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "ins-case-a", base.clone(), &rev);
    for (label, doc) in [("ins-a-mem", &compared), ("ins-a-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert!(doc.body[1].as_para().unwrap().mark.del.is_none(), "{label}: break before B must remain live");
        let sec0_h = doc.body[1].as_para().unwrap().section.as_ref().and_then(|s| s.headers.default).expect("section 0 keeps H0");
        assert_part_live(doc, sec0_h, "Header Zero", label);
        assert_part_live(doc, doc.last_section.headers.default.unwrap(), "Header Three", label);
        let del_breaks: Vec<u32> = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .filter(|p| p.mark.del.is_some())
            .filter_map(|p| p.section.as_ref().and_then(|s| s.headers.default))
            .collect();
        assert_eq!(del_breaks.len(), 2, "{label}: H1 and H2 breaks must both be deleted");
        for id in del_breaks {
            assert_part_wholly_deleted(doc, id, label);
        }
    }

    let acc_a = resolve_and_roundtrip(&tmp, "ins-case-a", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_a, "ins-a-acc");
    assert_eq!(acc_a.sections().len(), 3, "Accept All produces 3 sections");
    assert_eq!(acc_a.body.len(), 4, "Accept All body is [A, break, B+inline, C]");
    assert_eq!(acc_a.body[0].as_para().unwrap().plain_text(), "A");
    assert!(acc_a.body[1].as_para().unwrap().is_empty() && acc_a.body[1].as_para().unwrap().section.is_some());
    assert_eq!(acc_a.body[2].as_para().unwrap().plain_text(), "B");
    assert!(acc_a.body[2].as_para().unwrap().section.is_some(), "Accept All keeps inline break on B");
    assert_eq!(acc_a.body[3].as_para().unwrap().plain_text(), "C");
    assert_part_live(&acc_a, acc_a.sections()[0].1.headers.default.unwrap(), "Header Zero", "ins-a-acc-h0");
    assert_part_live(&acc_a, acc_a.last_section.headers.default.unwrap(), "Header Three", "ins-a-acc-h3");

    let rej_a = resolve_and_roundtrip(&tmp, "ins-case-a", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rej_a, "ins-a-rej");
    assert_eq!(rej_a.sections().len(), 4, "Reject All restores all 4 sections");
    assert_eq!(rej_a.body.len(), base.body.len());
    assert_eq!(rej_a.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_part_live(&rej_a, rej_a.sections()[0].1.headers.default.unwrap(), "Header Zero", "ins-a-rej-h0");
    assert_part_live(&rej_a, rej_a.sections()[1].1.headers.default.unwrap(), "Header One", "ins-a-rej-h1");
    assert_part_live(&rej_a, rej_a.sections()[2].1.headers.default.unwrap(), "Header Two", "ins-a-rej-h2");
    assert_part_live(&rej_a, rej_a.last_section.headers.default.unwrap(), "Header Three", "ins-a-rej-h3");

    // Case B: inserted break precedes original section 0 (`u = 0`), so alignment must skip the
    // inserted break rather than failing or dropping section 0's live header.
    let mut rev_lead = Document::new();
    let rl_ins = add_hf(&mut rev_lead, false, "Inserted Lead Header");
    let rl_h0 = add_hf(&mut rev_lead, false, "Header Zero");
    let rl_h3 = add_hf(&mut rev_lead, false, "Header Three");
    let mut p_lead = Paragraph::with_text("Lead", CharProps::default());
    p_lead.section = Some(Box::new(SectionProps { headers: HeaderSet { default: Some(rl_ins), ..Default::default() }, ..SectionProps::default() }));
    let rl_s0 = SectionProps { headers: HeaderSet { default: Some(rl_h0), ..Default::default() }, ..SectionProps::default() };
    rev_lead.body = vec![Arc::new(Block::Para(p_lead)), text_para("A"), break_para(rl_s0), text_para("B"), text_para("C")];
    rev_lead.last_section.headers.default = Some(rl_h3);

    let (compared_b, reopened_b) = compare_and_roundtrip(&tmp, "ins-case-b", base.clone(), &rev_lead);
    for (label, doc) in [("ins-b-mem", &compared_b), ("ins-b-rt", &reopened_b)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let lead_hdr = doc.body[0].as_para().unwrap().section.as_ref().and_then(|s| s.headers.default).expect("inserted lead section adopts header");
        assert_part_wholly_inserted(doc, lead_hdr, "Inserted Lead Header", label);
    }
    let acc_b = resolve_and_roundtrip(&tmp, "ins-case-b", reopened_b.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_b, "ins-b-acc");
    assert_eq!(acc_b.sections().len(), 3);
    assert_eq!(acc_b.plain_text(StoryRef::Body), rev_lead.plain_text(StoryRef::Body));
    assert!(acc_b.body[0].as_para().unwrap().section.is_some(), "Accept All keeps inserted lead break");
    assert!(acc_b.body[2].as_para().unwrap().is_empty() && acc_b.body[2].as_para().unwrap().section.is_some());
    assert_part_live(&acc_b, acc_b.sections()[0].1.headers.default.unwrap(), "Inserted Lead Header", "ins-b-acc-lead");
    assert_part_live(&acc_b, acc_b.sections()[1].1.headers.default.unwrap(), "Header Zero", "ins-b-acc-h0");
    assert_part_live(&acc_b, acc_b.last_section.headers.default.unwrap(), "Header Three", "ins-b-acc-h3");

    let rej_b = resolve_and_roundtrip(&tmp, "ins-case-b", reopened_b, false);
    assert_no_dangling_or_orphaned_hf(&rej_b, "ins-b-rej");
    assert_eq!(rej_b.sections().len(), 4);
    assert_eq!(rej_b.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_part_live(&rej_b, rej_b.sections()[0].1.headers.default.unwrap(), "Header Zero", "ins-b-rej-h0");
    assert_part_live(&rej_b, rej_b.sections()[1].1.headers.default.unwrap(), "Header One", "ins-b-rej-h1");
    assert_part_live(&rej_b, rej_b.sections()[2].1.headers.default.unwrap(), "Header Two", "ins-b-rej-h2");
    assert_part_live(&rej_b, rej_b.last_section.headers.default.unwrap(), "Header Three", "ins-b-rej-h3");

    // Case C: deleted cover + moved inline break (`Alpha` -> `Beta`) in its merge window keeps
    // `H0` live (absorbed onto `Beta` on Accept All) while marking `H_cover` deleted.
    let mut base_c = Document::new();
    let c_cov = add_hf(&mut base_c, false, "Cover Header");
    let c_h0 = add_hf(&mut base_c, false, "Body Zero Header");
    let c_h1 = add_hf(&mut base_c, false, "Body One Header");
    let c_s_cov = SectionProps { headers: HeaderSet { default: Some(c_cov), ..Default::default() }, ..SectionProps::default() };
    let mut p_alpha = Paragraph::with_text("Alpha", CharProps::default());
    p_alpha.section = Some(Box::new(SectionProps { headers: HeaderSet { default: Some(c_h0), ..Default::default() }, ..SectionProps::default() }));
    base_c.body = vec![text_para("Cover"), break_para(c_s_cov), Arc::new(Block::Para(p_alpha)), text_para("Beta"), text_para("Gamma")];
    base_c.last_section.headers.default = Some(c_h1);

    let mut rev_c = Document::new();
    let rc_h0 = add_hf(&mut rev_c, false, "Body Zero Header");
    let rc_h1 = add_hf(&mut rev_c, false, "Body One Header");
    let mut p_beta = Paragraph::with_text("Beta", CharProps::default());
    p_beta.section = Some(Box::new(SectionProps { headers: HeaderSet { default: Some(rc_h0), ..Default::default() }, ..SectionProps::default() }));
    rev_c.body = vec![text_para("Alpha"), Arc::new(Block::Para(p_beta)), text_para("Gamma")];
    rev_c.last_section.headers.default = Some(rc_h1);

    let (_, reopened_c) = compare_and_roundtrip(&tmp, "ins-case-c", base_c.clone(), &rev_c);
    assert_no_dangling_or_orphaned_hf(&reopened_c, "ins-c-rt");
    let acc_c = resolve_and_roundtrip(&tmp, "ins-case-c", reopened_c.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_c, "ins-c-acc");
    assert_eq!(acc_c.sections().len(), 2);
    assert_eq!(acc_c.plain_text(StoryRef::Body), rev_c.plain_text(StoryRef::Body));
    assert!(acc_c.body[1].as_para().unwrap().section.is_some());
    assert_part_live(&acc_c, acc_c.sections()[0].1.headers.default.unwrap(), "Body Zero Header", "ins-c-acc-h0");
    assert_part_live(&acc_c, acc_c.last_section.headers.default.unwrap(), "Body One Header", "ins-c-acc-h1");

    let rej_c = resolve_and_roundtrip(&tmp, "ins-case-c", reopened_c, false);
    assert_no_dangling_or_orphaned_hf(&rej_c, "ins-c-rej");
    assert_eq!(rej_c.sections().len(), 3);
    assert_eq!(rej_c.plain_text(StoryRef::Body), base_c.plain_text(StoryRef::Body));
    assert_part_live(&rej_c, rej_c.sections()[0].1.headers.default.unwrap(), "Cover Header", "ins-c-rej-cov");
    assert_part_live(&rej_c, rej_c.sections()[1].1.headers.default.unwrap(), "Body Zero Header", "ins-c-rej-h0");
    assert_part_live(&rej_c, rej_c.last_section.headers.default.unwrap(), "Body One Header", "ins-c-rej-h1");
}

/// #6276 (PR #8096 thread 2): Greedy section alignment must reserve by eligible carrier count
/// (not raw index) so an ineligible nonempty break on a wholly deleted paragraph is never emitted
/// as a match — both on the direct greedy unit case and end-to-end when `n * m > 10_000`.
#[test]
fn greedy_alignment_reserves_eligible_carriers_and_skips_ineligible_deleted_inline_break() {
    // Part A: direct greedy unit case — 3 revised empty breaks share gap 0 with eligible original
    // empty indices `{0, 1, 2, 4}` and ineligible nonempty deleted break at index `3`.
    let del_props = CharProps { del: Some(0), ..Default::default() };
    let make_del_empty = || {
        let mut p = Paragraph::new();
        p.mark.del = Some(0);
        p.section = Some(Box::new(SectionProps::default()));
        Arc::new(Block::Para(p))
    };
    let make_del_nonempty = || {
        let mut p = Paragraph::with_text("Deleted inline", del_props.clone());
        p.mark.del = Some(0);
        p.section = Some(Box::new(SectionProps::default()));
        Arc::new(Block::Para(p))
    };
    let make_live_nonempty = || {
        let mut p = Paragraph::with_text("Deleted inline", CharProps::default());
        p.section = Some(Box::new(SectionProps::default()));
        Arc::new(Block::Para(p))
    };

    let orig_body = vec![
        break_para(SectionProps::default()),
        break_para(SectionProps::default()),
        break_para(SectionProps::default()),
        make_live_nonempty(),
        break_para(SectionProps::default()),
        text_para("End"),
    ];
    let out = vec![
        break_para(SectionProps::default()), // u=0, live (v=0)
        break_para(SectionProps::default()), // u=1, live (v=1)
        break_para(SectionProps::default()), // u=2, live (v=2)
        make_del_nonempty(),                 // u=3, deleted nonempty (INELIGIBLE)
        make_del_empty(),                    // u=4, deleted empty (eligible)
        text_para("End"),
    ];
    let out_breaks = vec![(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)];
    // Tempt greedy to take `u = 2` for `v = 0` (leaving only ineligible `3` and eligible `4` for
    // two remaining revised breaks `v = 1, 2`).
    let score_of = |u: usize, v: usize| -> i64 {
        match (u, v) {
            (2, 0) => 10_000,
            (1, 0) => 500,
            (0, 0) => 100,
            _ => 10,
        }
    };
    let (pairs, all_legal) = super::super::compare::test_align_sections_greedy(&orig_body, &out, &out_breaks, 4, &score_of);
    assert!(all_legal, "every emitted greedy pair must satisfy OutBreakTopology::allows: {pairs:?}");
    assert!(!pairs.iter().any(|&(u, _)| u == 3), "ineligible nonempty deleted break u=3 must never be matched: {pairs:?}");
    assert_eq!(pairs, vec![(1, 0), (2, 1), (4, 2), (5, 3)]);

    // Part B: end-to-end Compare exceeding MAX_SECTION_ALIGN_CELLS (`104 * 100 > 10_000`).
    let tmp = TempTestDir::new("wc-cmp-6276-greedy-carriers");
    let mut base = Document::new();
    let h_a = add_hf(&mut base, false, "Gap Header A");
    let h_b = add_hf(&mut base, false, "Gap Header B");
    let h_c = add_hf(&mut base, false, "Gap Header C");
    let h_del_inline = add_hf(&mut base, false, "Deleted Inline Header");
    let h_d = add_hf(&mut base, false, "Gap Header D");
    let mut p_del_inline = Paragraph::with_text("Wholly Deleted Inline Carrier", CharProps::default());
    p_del_inline.section =
        Some(Box::new(SectionProps { headers: HeaderSet { default: Some(h_del_inline), ..Default::default() }, ..SectionProps::default() }));
    base.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..SectionProps::default() }));
    base.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(h_b), ..Default::default() }, ..SectionProps::default() }));
    base.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(h_c), ..Default::default() }, ..SectionProps::default() }));
    base.body.push(Arc::new(Block::Para(p_del_inline)));
    base.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(h_d), ..Default::default() }, ..SectionProps::default() }));

    let mut rev = Document::new();
    let rh_c = add_hf(&mut rev, false, "Gap Header C");
    let rh_d = add_hf(&mut rev, false, "Gap Header D");
    let rh_e = add_hf(&mut rev, false, "Gap Header E");
    // Revised `v = 0` matches `H_C` (tempting greedy to take `u = 2`).
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rh_c), ..Default::default() }, ..SectionProps::default() }));
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rh_d), ..Default::default() }, ..SectionProps::default() }));
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rh_e), ..Default::default() }, ..SectionProps::default() }));

    for idx in 0..96usize {
        let label = format!("Surviving section {idx}");
        base.body.push(text_para(&label));
        base.body.push(break_para(SectionProps::default()));
        rev.body.push(text_para(&label));
        rev.body.push(break_para(SectionProps::default()));
    }
    base.body.push(text_para("Final tail"));
    rev.body.push(text_para("Final tail"));

    // Original has 5 + 96 + 1 = 102 sections, revised has 3 + 96 + 1 = 100 sections -> 102 * 100 > 10_000.
    let (_, reopened) = compare_and_roundtrip(&tmp, "greedy-e2e", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "greedy-e2e-rt");
    let del_inline_id = reopened
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .find(|p| p.plain_text().contains("Wholly Deleted Inline Carrier"))
        .and_then(|p| p.section.as_ref().and_then(|s| s.headers.default))
        .expect("deleted inline break retains its header ref before Accept All");
    assert_part_wholly_deleted(&reopened, del_inline_id, "greedy-e2e-del-inline");

    let accepted = resolve_and_roundtrip(&tmp, "greedy-e2e", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "greedy-e2e-acc");
    assert_eq!(accepted.sections().len(), rev.sections().len());
    assert!(
        !stored_hf_ids(&accepted).iter().any(|&id| live_part_text(&accepted, id).contains("Deleted Inline Header")),
        "Accept All must strip the ineligible deleted inline break's header"
    );

    let rejected = resolve_and_roundtrip(&tmp, "greedy-e2e", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "greedy-e2e-rej");
    assert_eq!(rejected.sections().len(), base.sections().len());
    assert!(
        stored_hf_ids(&rejected).iter().any(|&id| live_part_text(&rejected, id) == "Deleted Inline Header"),
        "Reject All must restore Deleted Inline Header live"
    );
}

/// #6276 (PR #8096 thread 5): Greedy fallback with 10,000 breaks across distinct gaps must use
/// exact carriers for nonempty breaks and precomputed per-gap lists for empty breaks without
/// rescanning `orig_breaks` per revised break.
#[test]
fn greedy_alignment_handles_large_break_count_without_quadratic_rescan() {
    let pairs_count = 5_000usize; // 5,000 nonempty + 5,000 empty = 10,000 live breaks (+ 1 deleted empty)
    let mut orig_body: Vec<Arc<Block>> = Vec::with_capacity(pairs_count * 3 + 2);
    let mut out: Vec<Arc<Block>> = Vec::with_capacity(pairs_count * 3 + 2);
    let mut out_breaks: Vec<(usize, usize)> = Vec::with_capacity(pairs_count * 2 + 1);

    // Extra deleted empty break in gap 0 so `orig_secs.len() > rev_count`.
    let mut del_empty = Paragraph::new();
    del_empty.mark.del = Some(0);
    del_empty.section = Some(Box::new(SectionProps::default()));
    orig_body.push(break_para(SectionProps::default()));
    out.push(Arc::new(Block::Para(del_empty)));
    out_breaks.push((0, 0));

    for i in 0..pairs_count {
        // Nonempty inline break.
        let mut p_inline = Paragraph::with_text(&format!("Inline {i}"), CharProps::default());
        p_inline.section = Some(Box::new(SectionProps::default()));
        let blk_inline = Arc::new(Block::Para(p_inline));
        let idx_inline = orig_body.len();
        orig_body.push(blk_inline.clone());
        out.push(blk_inline);
        out_breaks.push((idx_inline, idx_inline));

        // Empty break separated by a surviving paragraph.
        let idx_empty = orig_body.len();
        let blk_empty = break_para(SectionProps::default());
        orig_body.push(blk_empty.clone());
        out.push(blk_empty);
        out_breaks.push((idx_empty, idx_empty));

        let sep = text_para(&format!("Content {i}"));
        orig_body.push(sep.clone());
        out.push(sep);
    }

    let rev_count = pairs_count * 2 + 1;
    let evals = std::cell::Cell::new(0usize);
    let score_of = |_u: usize, _v: usize| -> i64 {
        evals.set(evals.get().saturating_add(1));
        100
    };
    let stats = super::super::compare::test_align_sections_greedy_with_stats(&orig_body, &out, &out_breaks, rev_count, &score_of);
    let (pairs, all_legal) = (stats.pairs, stats.all_legal);
    assert!(all_legal, "all 10,000+ greedy pairs must satisfy topology constraints");
    assert_eq!(pairs.len(), rev_count);
    // Every live break (after the initial deleted empty break at u=0) maps to its exact carrier u=v+1.
    for (v, &(u, rv)) in pairs.iter().enumerate() {
        assert_eq!(rv, v);
        assert_eq!(u, v + 1);
    }
    assert!(evals.get() < rev_count * 2, "greedy alignment must stay linear in break count, not quadratic (saw {} score evaluations)", evals.get());
    assert!(
        stats.candidates_examined < rev_count * 2,
        "greedy alignment must not rescan candidate positions before filtering (examined {} candidates for {rev_count} revised sections)",
        stats.candidates_examined
    );

    // #6276 (PR #8096 thread 4754436838): Many deleted breaks spread across distinct gaps keep
    // `default_max - next_u` large (~2,000), so a distinct-gap rescan that filters before calling
    // `score_of` would examine ~4,000,000 candidate positions while still calling `score_of` linearly.
    let distinct_groups = 2_000usize;
    let mut orig2: Vec<Arc<Block>> = Vec::with_capacity(distinct_groups * 4 + 1);
    let mut out2: Vec<Arc<Block>> = Vec::with_capacity(distinct_groups * 4 + 1);
    let mut breaks2: Vec<(usize, usize)> = Vec::with_capacity(distinct_groups * 3);
    for i in 0..distinct_groups {
        // Deleted empty break in its own gap (separated from the live empty break by a paragraph).
        let del_idx = orig2.len();
        let mut del_brk = Paragraph::new();
        del_brk.mark.del = Some(0);
        del_brk.section = Some(Box::new(SectionProps::default()));
        orig2.push(break_para(SectionProps::default()));
        out2.push(Arc::new(Block::Para(del_brk)));
        breaks2.push((del_idx, del_idx));

        let mid = text_para(&format!("Between {i}"));
        orig2.push(mid.clone());
        out2.push(mid);

        // Live empty break in the next distinct gap.
        let live_idx = orig2.len();
        let live_brk = break_para(SectionProps::default());
        orig2.push(live_brk.clone());
        out2.push(live_brk);
        breaks2.push((live_idx, live_idx));

        // Live nonempty inline break.
        let mut inline_p = Paragraph::with_text(&format!("Keep {i}"), CharProps::default());
        inline_p.section = Some(Box::new(SectionProps::default()));
        let inline_blk = Arc::new(Block::Para(inline_p));
        let inline_idx = orig2.len();
        orig2.push(inline_blk.clone());
        out2.push(inline_blk);
        breaks2.push((inline_idx, inline_idx));
    }
    let tail = text_para("Final");
    orig2.push(tail.clone());
    out2.push(tail);

    let rev_count2 = distinct_groups * 2 + 1;
    let evals2 = std::cell::Cell::new(0usize);
    let score2 = |_u: usize, _v: usize| -> i64 {
        evals2.set(evals2.get().saturating_add(1));
        100
    };
    let stats2 = super::super::compare::test_align_sections_greedy_with_stats(&orig2, &out2, &breaks2, rev_count2, &score2);
    assert!(stats2.all_legal, "distinct-gap deleted-break pairs must all satisfy topology constraints");
    assert_eq!(stats2.pairs.len(), rev_count2);
    assert!(evals2.get() < rev_count2 * 2, "distinct-gap score calls must remain linear (saw {})", evals2.get());
    assert!(
        stats2.candidates_examined < rev_count2 * 2,
        "distinct-gap pre-filter candidates examined must remain linear, not quadratic (saw {} for {rev_count2} revised sections)",
        stats2.candidates_examined
    );
}

/// #6276 (PR #8096 thread 4754436820): Single-gap empty-break scoring in `align_sections_greedy`
/// must stay bounded by a per-gap work budget (avoiding ~100M score calls on 20k original / 10k
/// revised empty breaks in one gap), degrade cleanly to a legal carrier-preserving mapping on
/// exhaustion (even after an earlier break jumped past a later carrier), and preserve exact greedy
/// scoring on small ranges.
#[test]
fn greedy_alignment_bounds_single_gap_empty_break_work_and_preserves_small_scoring() {
    let make_del_empty = || {
        let mut p = Paragraph::new();
        p.mark.del = Some(0);
        p.section = Some(Box::new(SectionProps::default()));
        Arc::new(Block::Para(p))
    };

    // Part A: 20,000 original empty breaks / 10,000 revised empty breaks all in gap 0.
    let orig_empty = 20_000usize;
    let rev_empty = 10_000usize;
    let mut orig_a: Vec<Arc<Block>> = Vec::with_capacity(orig_empty + 1);
    let mut out_a: Vec<Arc<Block>> = Vec::with_capacity(orig_empty + 1);
    let mut breaks_a: Vec<(usize, usize)> = Vec::with_capacity(orig_empty);
    for i in 0..orig_empty {
        orig_a.push(break_para(SectionProps::default()));
        if i % 2 == 0 {
            out_a.push(break_para(SectionProps::default()));
        } else {
            out_a.push(make_del_empty());
        }
        breaks_a.push((i, i));
    }
    orig_a.push(text_para("Tail A"));
    out_a.push(text_para("Tail A"));

    let rev_count_a = rev_empty + 1;
    let evals_a = std::cell::Cell::new(0usize);
    let score_a = |_u: usize, _v: usize| -> i64 {
        evals_a.set(evals_a.get().saturating_add(1));
        100
    };
    let stats_a = super::super::compare::test_align_sections_greedy_with_stats(&orig_a, &out_a, &breaks_a, rev_count_a, &score_a);
    assert!(stats_a.all_legal, "20k/10k single-gap fallback must emit only legal pairs");
    assert_eq!(stats_a.pairs.len(), rev_count_a);
    assert!(stats_a.pairs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1), "pairs must stay strictly monotonic");
    // Every live break maps to its exact carrier (`2 * v`) when budget exhausts on gap entry.
    for (v, &(u, rv)) in stats_a.pairs.iter().take(rev_empty).enumerate() {
        assert_eq!(rv, v);
        assert_eq!(u, v * 2);
    }
    assert_eq!(stats_a.pairs[rev_empty], (orig_empty, rev_empty));
    assert!(evals_a.get() <= 10_000, "20k/10k single-gap scoring must be bounded by per-gap work budget (saw {} evals)", evals_a.get());
    assert!(
        stats_a.candidates_examined <= rev_count_a * 2 + 10_000,
        "20k/10k single-gap candidates examined must stay bounded (saw {})",
        stats_a.candidates_examined
    );

    // Part B: 1,000 original / 500 revised empty breaks in gap 0 where early scored breaks jump
    // past later breaks' carriers before the per-gap budget exhausts mid-gap.
    let orig_b_n = 1_000usize;
    let rev_b_n = 500usize;
    let mut orig_b: Vec<Arc<Block>> = Vec::with_capacity(orig_b_n + 1);
    let mut out_b: Vec<Arc<Block>> = Vec::with_capacity(orig_b_n + 1);
    let mut breaks_b: Vec<(usize, usize)> = Vec::with_capacity(orig_b_n);
    for i in 0..orig_b_n {
        orig_b.push(break_para(SectionProps::default()));
        if i < rev_b_n {
            out_b.push(break_para(SectionProps::default()));
        } else {
            out_b.push(make_del_empty());
        }
        breaks_b.push((i, i));
    }
    orig_b.push(text_para("Tail B"));
    out_b.push(text_para("Tail B"));

    let evals_b = std::cell::Cell::new(0usize);
    let score_b = |u: usize, v: usize| -> i64 {
        evals_b.set(evals_b.get().saturating_add(1));
        // Tempt `v = 0` to pick `u = 120`, jumping past `carrier_u` for `v = 1..=120`.
        if v == 0 && u == 120 { 50_000 } else { 10 }
    };
    let stats_b = super::super::compare::test_align_sections_greedy_with_stats(&orig_b, &out_b, &breaks_b, rev_b_n + 1, &score_b);
    assert!(stats_b.all_legal, "mid-gap budget exhaustion after carrier jump must stay strictly legal");
    assert_eq!(stats_b.pairs.len(), rev_b_n + 1);
    assert_eq!(stats_b.pairs[0], (120, 0), "early break before budget exhaustion keeps scored match");
    assert!(stats_b.pairs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1), "post-exhaustion pairs must stay strictly monotonic");
    assert!(evals_b.get() <= 10_000 + orig_b_n, "mid-gap scoring must remain bounded (saw {} evals)", evals_b.get());

    // Part C: Small single-gap range (20 original / 5 revised) keeps full greedy scoring.
    let orig_c_n = 20usize;
    let rev_c_n = 5usize;
    let mut orig_c: Vec<Arc<Block>> = Vec::with_capacity(orig_c_n + 1);
    let mut out_c: Vec<Arc<Block>> = Vec::with_capacity(orig_c_n + 1);
    let mut breaks_c: Vec<(usize, usize)> = Vec::with_capacity(orig_c_n);
    for i in 0..orig_c_n {
        orig_c.push(break_para(SectionProps::default()));
        if i < rev_c_n {
            out_c.push(break_para(SectionProps::default()));
        } else {
            out_c.push(make_del_empty());
        }
        breaks_c.push((i, i));
    }
    orig_c.push(text_para("Tail C"));
    out_c.push(text_para("Tail C"));

    let preferred = [(3usize, 0usize), (7, 1), (11, 2), (14, 3), (18, 4)];
    let score_c = |u: usize, v: usize| -> i64 { if preferred.contains(&(u, v)) { 10_000 } else { 10 } };
    let stats_c = super::super::compare::test_align_sections_greedy_with_stats(&orig_c, &out_c, &breaks_c, rev_c_n + 1, &score_c);
    assert!(stats_c.all_legal);
    assert_eq!(stats_c.pairs, vec![(3, 0), (7, 1), (11, 2), (14, 3), (18, 4), (20, 5)]);
}

/// Builds a paragraph from `(text, props)` run pieces.
fn runs_para(pieces: &[(&str, &CharProps)]) -> Arc<Block> {
    let mut p = Paragraph::new();
    for &(txt, props) in pieces {
        let at = p.len();
        let _ = p.insert_text(at, txt, props);
    }
    Arc::new(Block::Para(p))
}

/// #6276 (PR #8096 thread 3): With `whiteSpace: false`, header/footer signatures must normalize
/// whitespace across formatting-run boundaries so significant word separators (e.g. bold `"A "` +
/// regular `"B"` vs bold `"A"` + regular `"B"`) are preserved with their formatting association
/// while redundant and leading/trailing spaces still collapse.
#[test]
fn whitespace_false_preserves_word_separators_at_formatting_run_boundaries() {
    let tmp = TempTestDir::new("wc-cmp-6276-ws-run-boundary");
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    // Signature-level verification with `whiteSpace: false`.
    let mut orig_sig = Document::new();
    let h_bold_sp = orig_sig.add_part(PartKind::Header, vec![runs_para(&[("A ", &bold), ("B", &plain)])]);
    let h_no_sp = orig_sig.add_part(PartKind::Header, vec![runs_para(&[("A", &bold), ("B", &plain)])]);
    let h_plain_sp = orig_sig.add_part(PartKind::Header, vec![runs_para(&[("A", &bold), (" B", &plain)])]);
    orig_sig.body = vec![
        break_para(SectionProps { headers: HeaderSet { default: Some(h_bold_sp), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_no_sp), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_plain_sp), ..Default::default() }, ..Default::default() }),
        text_para("End"),
    ];

    let mut rev_sig = Document::new();
    let rh_redundant = rev_sig.add_part(PartKind::Header, vec![runs_para(&[("  A  ", &bold), ("  B  ", &plain)])]);
    let rh_no_sp = rev_sig.add_part(PartKind::Header, vec![runs_para(&[("A", &bold), ("B", &plain)])]);
    let rh_plain_redundant = rev_sig.add_part(PartKind::Header, vec![runs_para(&[("A", &bold), ("   B", &plain)])]);
    rev_sig.body = vec![
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_redundant), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_no_sp), ..Default::default() }, ..Default::default() }),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_plain_redundant), ..Default::default() }, ..Default::default() }),
        text_para("End"),
    ];

    let stats = super::super::compare::test_section_sig_stats_with_ws(&orig_sig, &rev_sig, false, true);
    assert!(stats.direct_eq_matches_interned, "interned equality must match direct signature equality");
    assert_ne!(stats.orig_eff_sigs[0][0], stats.orig_eff_sigs[1][0], "bold 'A ' + 'B' must differ from bold 'A' + 'B'");
    assert_ne!(stats.orig_eff_sigs[2][0], stats.orig_eff_sigs[1][0], "bold 'A' + ' B' must differ from bold 'A' + 'B'");
    assert_ne!(stats.orig_eff_sigs[0][0], stats.orig_eff_sigs[2][0], "separator formatting association must be retained");
    assert_eq!(stats.orig_eff_sigs[0][0], stats.rev_eff_sigs[0][0], "redundant boundary spaces and outer spaces must collapse");
    assert_eq!(stats.orig_eff_sigs[1][0], stats.rev_eff_sigs[1][0], "'AB' matches 'AB'");
    assert_eq!(stats.orig_eff_sigs[2][0], stats.rev_eff_sigs[2][0], "redundant leading spaces on second run collapse");

    // End-to-end Compare with `whiteSpace: false`: deleted cover owns bold "A " + regular "B",
    // surviving section inherits in original and has explicit bold "A" + regular "B" in revised.
    // The revised "AB" header must be adopted instead of reusing the deleted cover's "A B" header.
    let mut base = Document::new();
    let cover_h = base.add_part(PartKind::Header, vec![runs_para(&[("A ", &bold), ("B", &plain)])]);
    base.body = vec![
        text_para("Removed cover"),
        break_para(SectionProps { headers: HeaderSet { default: Some(cover_h), ..Default::default() }, ..Default::default() }),
        text_para("Surviving body"),
    ];

    let mut rev = Document::new();
    let rev_h = rev.add_part(PartKind::Header, vec![runs_para(&[("A", &bold), ("B", &plain)])]);
    rev.body = vec![text_para("Surviving body")];
    rev.last_section.headers.default = Some(rev_h);

    let rev_path = tmp.path("ws-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();
    let mut s = Session::new(base.clone());
    s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "whiteSpace": false, "showIn": "new"})).unwrap();
    let cmp_path = tmp.path("ws-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();

    for (label, doc) in [("ws-mem", &s.doc), ("ws-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_part_wholly_deleted(doc, doc.sections()[0].1.headers.default.unwrap(), label);
        let adopted_id = doc.last_section.headers.default.expect("surviving section adopts revised 'AB' header");
        assert_part_wholly_inserted(doc, adopted_id, "AB", label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "ws", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "ws-acc");
    assert_eq!(accepted.sections().len(), 1);
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "AB", "ws-acc");

    let rejected = resolve_and_roundtrip(&tmp, "ws", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "ws-rej");
    assert_eq!(rejected.sections().len(), 2);
    assert_eq!(rejected.last_section.headers.default, None);
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "A B", "ws-rej");
}

/// Builds a paragraph containing a single inline image backed by media key `media`.
fn image_para(media: String) -> Arc<Block> {
    let mut p = Paragraph::new();
    let img = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 100.0,
        h: 50.0,
        alt: "logo".into(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, img, &CharProps::default()).unwrap();
    Arc::new(Block::Para(p))
}

/// Returns the bytes of the first inline image inside header/footer part `part_id`.
fn header_image_bytes(doc: &Document, part_id: u32) -> Vec<u8> {
    let part = doc.parts.get(&part_id).expect("header part exists");
    let media_key = part
        .blocks
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .find_map(|o| match o {
            wordcraft_doc::para::InlineObject::Image { media, .. } => Some(media.as_str()),
            _ => None,
        })
        .expect("header contains inline image");
    doc.media.get(media_key).expect("image media bytes exist").as_ref().clone()
}

/// #6276 (PR #8096 thread 4): Header/footer signatures must compare pictures by byte content
/// rather than raw media key: a changed picture under the same key (`image1.png`) must be adopted
/// (both when header-only and when also referenced in the revised body), while equal picture bytes
/// under different keys (`image1.png` vs `image2.png`) must keep equal-content reuse working.
#[test]
fn header_picture_identity_compares_by_content_for_adoption_and_reuse() {
    let tmp = TempTestDir::new("wc-cmp-6276-hf-picture-id");
    let png_a = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let png_b = vec![0x89, b'P', b'N', b'G', 9, 8, 7, 6];
    let png_body = vec![0x89, b'P', b'N', b'G', 5, 5, 5, 5];

    // Case A: changed picture under the same key ("image1.png") -> revised header must be adopted.
    let mut base_a = Document::new();
    let ka = base_a.add_media(png_a.clone(), "png");
    let ha = base_a.add_part(PartKind::Header, vec![image_para(ka)]);
    base_a.body = vec![
        text_para("Cover A"),
        break_para(SectionProps { headers: HeaderSet { default: Some(ha), ..Default::default() }, ..Default::default() }),
        text_para("Body A"),
    ];

    let mut rev_a = Document::new();
    let rka = rev_a.add_media(png_b.clone(), "png");
    let rha = rev_a.add_part(PartKind::Header, vec![image_para(rka)]);
    rev_a.body = vec![text_para("Body A")];
    rev_a.last_section.headers.default = Some(rha);

    let (cmp_a, rt_a) = compare_and_roundtrip(&tmp, "pic-same-key", base_a.clone(), &rev_a);
    for (label, doc) in [("pic-a-mem", &cmp_a), ("pic-a-rt", &rt_a)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let old_id = doc.sections()[0].1.headers.default.expect("cover retains old header");
        let new_id = doc.last_section.headers.default.expect("survivor adopts changed-picture header");
        assert_ne!(old_id, new_id, "{label}: changed picture must be adopted as a distinct part");
        assert_eq!(header_image_bytes(doc, old_id), png_a, "{label}: deleted cover retains original picture");
        assert_eq!(header_image_bytes(doc, new_id), png_b, "{label}: adopted header carries revised picture");
    }

    let acc_a = resolve_and_roundtrip(&tmp, "pic-same-key", rt_a.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_a, "pic-a-acc");
    assert_eq!(acc_a.sections().len(), 1);
    assert_eq!(header_image_bytes(&acc_a, acc_a.last_section.headers.default.unwrap()), png_b, "Accept All keeps revised header picture");

    let rej_a = resolve_and_roundtrip(&tmp, "pic-same-key", rt_a, false);
    assert_no_dangling_or_orphaned_hf(&rej_a, "pic-a-rej");
    assert_eq!(rej_a.sections().len(), 2);
    assert_eq!(rej_a.last_section.headers.default, None);
    assert_eq!(header_image_bytes(&rej_a, rej_a.sections()[0].1.headers.default.unwrap()), png_a, "Reject All restores original header picture");

    // Case B: changed picture under the same key ("image1.png") is ALSO referenced in the revised
    // body (so `raw_media` already moved it into `doc.media` via `media_map` before section diff).
    let mut rev_b = Document::new();
    let rkb = rev_b.add_media(png_b.clone(), "png");
    let rhb = rev_b.add_part(PartKind::Header, vec![image_para(rkb.clone())]);
    rev_b.body = vec![text_para("Body A"), image_para(rkb)];
    rev_b.last_section.headers.default = Some(rhb);

    let (_, rt_b) = compare_and_roundtrip(&tmp, "pic-shared-body", base_a.clone(), &rev_b);
    assert_no_dangling_or_orphaned_hf(&rt_b, "pic-b-rt");
    let new_b = rt_b.last_section.headers.default.expect("survivor adopts changed-picture header even when key was remapped by body");
    assert_eq!(header_image_bytes(&rt_b, new_b), png_b);
    let acc_b = resolve_and_roundtrip(&tmp, "pic-shared-body", rt_b.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_b, "pic-b-acc");
    assert_eq!(header_image_bytes(&acc_b, acc_b.last_section.headers.default.unwrap()), png_b);
    let rej_b = resolve_and_roundtrip(&tmp, "pic-shared-body", rt_b, false);
    assert_no_dangling_or_orphaned_hf(&rej_b, "pic-b-rej");
    assert_eq!(rej_b.last_section.headers.default, None);
    assert_eq!(header_image_bytes(&rej_b, rej_b.sections()[0].1.headers.default.unwrap()), png_a);

    // Case C: equal-content picture under DIFFERENT keys ("image1.png" in base vs "image2.png" in
    // revised because revised has another body image first) must reuse the cover's header cleanly.
    let mut rev_c = Document::new();
    let rk_other = rev_c.add_media(png_body, "png"); // takes image1.png
    let rk_same = rev_c.add_media(png_a.clone(), "png"); // takes image2.png
    assert_ne!(rk_other, rk_same);
    let rhc = rev_c.add_part(PartKind::Header, vec![image_para(rk_same)]);
    rev_c.body = vec![text_para("Body A"), image_para(rk_other)];
    rev_c.last_section.headers.default = Some(rhc);

    let (cmp_c, rt_c) = compare_and_roundtrip(&tmp, "pic-equal-diff-key", base_a, &rev_c);
    for (label, doc) in [("pic-c-mem", &cmp_c), ("pic-c-rt", &rt_c)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.last_section.headers.default, None, "{label}: equal-content header must be reused via link-to-previous, not duplicated");
        let kept_id = doc.sections()[0].1.headers.default.expect("cover header stays live for reuse");
        let part = doc.parts.get(&kept_id).unwrap();
        assert!(part.blocks[0].as_para().unwrap().mark.del.is_none(), "{label}: reused picture header must stay live");
        assert_eq!(header_image_bytes(doc, kept_id), png_a);
    }

    let acc_c = resolve_and_roundtrip(&tmp, "pic-equal-diff-key", rt_c.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_c, "pic-c-acc");
    assert_eq!(acc_c.sections().len(), 1);
    assert_eq!(header_image_bytes(&acc_c, acc_c.last_section.headers.default.unwrap()), png_a);

    let rej_c = resolve_and_roundtrip(&tmp, "pic-equal-diff-key", rt_c, false);
    assert_no_dangling_or_orphaned_hf(&rej_c, "pic-c-rej");
    assert_eq!(rej_c.sections().len(), 2);
    assert_eq!(rej_c.last_section.headers.default, None);
    assert_eq!(header_image_bytes(&rej_c, rej_c.sections()[0].1.headers.default.unwrap()), png_a);
}

/// Builds a paragraph containing a single text-box shape referencing `story_id`.
fn textbox_para(story_id: u32) -> Arc<Block> {
    let mut p = Paragraph::new();
    let shape = wordcraft_doc::para::InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 120.0,
        h: 60.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(story_id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    p.insert_object(0, shape, &CharProps::default()).unwrap();
    Arc::new(Block::Para(p))
}

/// Returns the bytes of the first inline image found inside a text box referenced by header/footer
/// part `part_id`.
fn header_textbox_image_bytes(doc: &Document, part_id: u32) -> Vec<u8> {
    let part = doc.parts.get(&part_id).expect("header part exists");
    let story_id = part
        .blocks
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .find_map(|o| match o {
            wordcraft_doc::para::InlineObject::Shape { story: Some(id), .. } => Some(*id),
            _ => None,
        })
        .expect("header contains text box");
    header_image_bytes(doc, story_id)
}

/// #6276 (PR #8096 thread 4754436753): Media canonicalization caches per `(side, source_key)` so
/// 100 references to one media blob per side hash the blob once per side rather than per
/// reference, while still distinguishing different bytes under the same key across sides.
#[test]
fn header_media_interner_caches_canonical_ids_per_source_key_and_side() {
    let blob_a = vec![0x89, b'P', b'N', b'G', 10, 20, 30, 40];
    let blob_b = vec![0x89, b'P', b'N', b'G', 90, 80, 70, 60];

    let mut orig = Document::new();
    let k_orig = orig.add_media(blob_a.clone(), "png");
    let mut rev_diff = Document::new();
    let k_rev_diff = rev_diff.add_media(blob_b, "png");
    assert_eq!(k_orig, k_rev_diff, "both sides use the same raw key");

    let mut rev_same_diff_key = Document::new();
    let _k_pad = rev_same_diff_key.add_media(vec![1, 2, 3], "png");
    let k_rev_same = rev_same_diff_key.add_media(blob_a, "png");
    assert_ne!(k_orig, k_rev_same, "equal bytes under a different source key");

    // 100 distinct headers on each side, each referencing the same media key (100 references/side).
    for i in 0..100usize {
        let ho = orig.add_part(PartKind::Header, vec![text_para(&format!("H{i}")), image_para(k_orig.clone())]);
        orig.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(ho), ..Default::default() }, ..Default::default() }));
        let hr = rev_diff.add_part(PartKind::Header, vec![text_para(&format!("H{i}")), image_para(k_rev_diff.clone())]);
        rev_diff.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(hr), ..Default::default() }, ..Default::default() }));
        let hs = rev_same_diff_key.add_part(PartKind::Header, vec![text_para(&format!("H{i}")), image_para(k_rev_same.clone())]);
        rev_same_diff_key
            .body
            .push(break_para(SectionProps { headers: HeaderSet { default: Some(hs), ..Default::default() }, ..Default::default() }));
    }
    orig.body.push(text_para("End"));
    rev_diff.body.push(text_para("End"));
    rev_same_diff_key.body.push(text_para("End"));

    let stats_diff = super::super::compare::test_section_sig_stats(&orig, &rev_diff, false);
    assert_eq!(stats_diff.built_parts, 200);
    assert_eq!(stats_diff.media_blob_hashes, 2, "100 references per side must hash each source key once per side");
    assert_ne!(stats_diff.orig_eff_sigs[0][0], stats_diff.rev_eff_sigs[0][0], "same key with different bytes across sides must differ");

    let stats_same = super::super::compare::test_section_sig_stats(&orig, &rev_same_diff_key, false);
    assert_eq!(stats_same.media_blob_hashes, 2, "100 references per side must still hash each key once per side");
    assert_eq!(stats_same.orig_eff_sigs[0][0], stats_same.rev_eff_sigs[0][0], "equal bytes under different keys must canonicalize equal");
}

/// #6276 (PR #8096 thread 4754436768): Header/footer signatures must include the structural and
/// content-keyed media signature of referenced text-box stories (with a cycle guard), so a
/// changed picture inside a header's text box is adopted while equal bytes under different keys
/// still reuse and cyclic text-box links terminate cleanly.
#[test]
fn header_textbox_picture_identity_adopts_changes_reuses_equal_and_guards_cycles() {
    let tmp = TempTestDir::new("wc-cmp-6276-hf-tb-pic");
    let png_a = vec![0x89, b'P', b'N', b'G', 11, 22, 33, 44];
    let png_b = vec![0x89, b'P', b'N', b'G', 99, 88, 77, 66];
    let png_other = vec![0x89, b'P', b'N', b'G', 55, 55, 55, 55];

    // Case A: changed picture inside a header's text box under the same key ("image1.png").
    let mut base = Document::new();
    let ka = base.add_media(png_a.clone(), "png");
    let tb_a = base.add_part(PartKind::TextBox, vec![text_para("Box"), image_para(ka)]);
    let h_a = base.add_part(PartKind::Header, vec![textbox_para(tb_a)]);
    base.body = vec![
        text_para("Cover"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Body"),
    ];

    let mut rev = Document::new();
    let rkb = rev.add_media(png_b.clone(), "png");
    let rtb_b = rev.add_part(PartKind::TextBox, vec![text_para("Box"), image_para(rkb)]);
    let rh_b = rev.add_part(PartKind::Header, vec![textbox_para(rtb_b)]);
    rev.body = vec![text_para("Body")];
    rev.last_section.headers.default = Some(rh_b);

    let (cmp_a, rt_a) = compare_and_roundtrip(&tmp, "tb-pic-changed", base.clone(), &rev);
    for (label, doc) in [("tb-a-mem", &cmp_a), ("tb-a-rt", &rt_a)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let old_id = doc.sections()[0].1.headers.default.expect("cover keeps old header");
        let new_id = doc.last_section.headers.default.expect("survivor adopts header with changed text-box picture");
        assert_ne!(old_id, new_id, "{label}: changed picture inside text box must be adopted as a distinct header");
        assert_eq!(header_textbox_image_bytes(doc, old_id), png_a, "{label}: deleted cover retains original text-box picture");
        assert_eq!(header_textbox_image_bytes(doc, new_id), png_b, "{label}: adopted header carries revised text-box picture");
    }

    let acc_a = resolve_and_roundtrip(&tmp, "tb-pic-changed", rt_a.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_a, "tb-a-acc");
    assert_eq!(acc_a.sections().len(), 1);
    assert_eq!(header_textbox_image_bytes(&acc_a, acc_a.last_section.headers.default.unwrap()), png_b);

    let rej_a = resolve_and_roundtrip(&tmp, "tb-pic-changed", rt_a, false);
    assert_no_dangling_or_orphaned_hf(&rej_a, "tb-a-rej");
    assert_eq!(rej_a.sections().len(), 2);
    assert_eq!(rej_a.last_section.headers.default, None);
    assert_eq!(header_textbox_image_bytes(&rej_a, rej_a.sections()[0].1.headers.default.unwrap()), png_a);

    // Case B: equal picture bytes inside a header's text box under a different media key reuse.
    let mut rev_reuse = Document::new();
    let rk_other = rev_reuse.add_media(png_other, "png");
    let rk_same = rev_reuse.add_media(png_a.clone(), "png");
    assert_ne!(rk_other, rk_same);
    let rtb_same = rev_reuse.add_part(PartKind::TextBox, vec![text_para("Box"), image_para(rk_same)]);
    let rh_same = rev_reuse.add_part(PartKind::Header, vec![textbox_para(rtb_same)]);
    rev_reuse.body = vec![text_para("Body"), image_para(rk_other)];
    rev_reuse.last_section.headers.default = Some(rh_same);

    let (cmp_b, rt_b) = compare_and_roundtrip(&tmp, "tb-pic-reuse", base, &rev_reuse);
    for (label, doc) in [("tb-b-mem", &cmp_b), ("tb-b-rt", &rt_b)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.last_section.headers.default, None, "{label}: equal text-box picture under different key must reuse");
        let kept_id = doc.sections()[0].1.headers.default.expect("cover header stays live for reuse");
        assert!(doc.parts.get(&kept_id).unwrap().blocks[0].as_para().unwrap().mark.del.is_none());
        assert_eq!(header_textbox_image_bytes(doc, kept_id), png_a);
    }

    let acc_b = resolve_and_roundtrip(&tmp, "tb-pic-reuse", rt_b, true);
    assert_no_dangling_or_orphaned_hf(&acc_b, "tb-b-acc");
    assert_eq!(header_textbox_image_bytes(&acc_b, acc_b.last_section.headers.default.unwrap()), png_a);

    // Case C: cyclic text-box references terminate cleanly and compare equal across distinct part IDs.
    let mut cyc1 = Document::new();
    let c1_a = cyc1.add_part(PartKind::TextBox, vec![text_para("Cycle")]);
    let c1_b = cyc1.add_part(PartKind::TextBox, vec![textbox_para(c1_a)]);
    cyc1.parts.get_mut(&c1_a).unwrap().blocks.push(textbox_para(c1_b));
    let h_c1 = cyc1.add_part(PartKind::Header, vec![textbox_para(c1_a)]);
    cyc1.last_section.headers.default = Some(h_c1);

    let mut cyc2 = Document::new();
    let _pad = cyc2.add_part(PartKind::TextBox, vec![text_para("Unused")]);
    let c2_a = cyc2.add_part(PartKind::TextBox, vec![text_para("Cycle")]);
    let c2_b = cyc2.add_part(PartKind::TextBox, vec![textbox_para(c2_a)]);
    cyc2.parts.get_mut(&c2_a).unwrap().blocks.push(textbox_para(c2_b));
    let h_c2 = cyc2.add_part(PartKind::Header, vec![textbox_para(c2_a)]);
    cyc2.last_section.headers.default = Some(h_c2);
    assert_ne!(c1_a, c2_a);

    let cyc_stats = super::super::compare::test_section_sig_stats(&cyc1, &cyc2, true);
    assert!(cyc_stats.direct_eq_matches_interned);
    assert_eq!(cyc_stats.orig_eff_sigs[0][0], cyc_stats.rev_eff_sigs[0][0], "isomorphic text-box cycles must sign equal across distinct IDs");
}

/// #6276 (PR #8096 thread 4754436786): An unmatched inserted leading section (with no preceding
/// original break to align against) must adopt its explicit header and footer as tracked
/// insertions so Accept All retains them and Reject All removes them cleanly.
#[test]
fn unmatched_inserted_leading_section_adopts_header_and_footer_roundtrips_accept_and_reject() {
    let tmp = TempTestDir::new("wc-cmp-6276-unmatched-lead");

    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Orig Sec 0 Header");
    let h1 = add_hf(&mut base, false, "Orig Sec 1 Header");
    let h2 = add_hf(&mut base, false, "Orig Sec 2 Header");
    let h3 = add_hf(&mut base, false, "Orig Final Header");
    base.body = vec![
        text_para("Keep A1"),
        text_para("Keep A2"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..Default::default() }),
        text_para("Drop B"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..Default::default() }),
        text_para("Drop C"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h2), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    base.last_section.headers.default = Some(h3);

    let mut rev = Document::new();
    let rl_h = add_hf(&mut rev, false, "Leading Inserted Header");
    let rl_f = add_hf(&mut rev, true, "Leading Inserted Footer");
    let rh0 = add_hf(&mut rev, false, "Orig Sec 0 Header");
    let rh3 = add_hf(&mut rev, false, "Orig Final Header");
    rev.body = vec![
        text_para("New Lead"),
        break_para(SectionProps {
            headers: HeaderSet { default: Some(rl_h), ..Default::default() },
            footers: HeaderSet { default: Some(rl_f), ..Default::default() },
            ..Default::default()
        }),
        text_para("Keep A1"),
        text_para("Keep A2"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    rev.last_section.headers.default = Some(rh3);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "unmatched-lead", base.clone(), &rev);
    for (label, doc) in [("lead-mem", &compared), ("lead-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let lead_brk =
            doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.section.is_some() && p.mark.ins.is_some()).expect("inserted lead break");
        assert!(lead_brk.mark.del.is_none(), "{label}: inserted lead break must not carry del mark");
        let sec = lead_brk.section.as_ref().unwrap();
        assert_part_wholly_inserted(doc, sec.headers.default.expect("lead adopts header"), "Leading Inserted Header", label);
        assert_part_wholly_inserted(doc, sec.footers.default.expect("lead adopts footer"), "Leading Inserted Footer", label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "unmatched-lead", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "lead-acc");
    assert_eq!(accepted.sections().len(), 3);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Leading Inserted Header", "lead-acc-h");
    assert_part_live(&accepted, accepted.sections()[0].1.footers.default.unwrap(), "Leading Inserted Footer", "lead-acc-f");
    assert_part_live(&accepted, accepted.sections()[1].1.headers.default.unwrap(), "Orig Sec 0 Header", "lead-acc-h0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Orig Final Header", "lead-acc-h3");

    let rejected = resolve_and_roundtrip(&tmp, "unmatched-lead", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "lead-rej");
    assert_eq!(rejected.sections().len(), 4);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert!(!stored_hf_ids(&rejected).iter().any(|&id| live_part_text(&rejected, id).contains("Leading Inserted")));
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "Orig Sec 0 Header", "lead-rej-h0");
    assert_part_live(&rejected, rejected.sections()[1].1.headers.default.unwrap(), "Orig Sec 1 Header", "lead-rej-h1");
    assert_part_live(&rejected, rejected.sections()[2].1.headers.default.unwrap(), "Orig Sec 2 Header", "lead-rej-h2");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Orig Final Header", "lead-rej-h3");
}

/// #6276 (PR #8096 thread 4754436797): When a deleted original break matches an inserted revised
/// break and gains an explicit header/footer, the adopted part must attach to the surviving
/// inserted break paragraph — never to the deleted original break — so Accept All keeps it and
/// Reject All strips it cleanly without mutating the original break.
#[test]
fn gained_header_on_deleted_break_matched_to_inserted_break_attaches_to_surviving_break() {
    let tmp = TempTestDir::new("wc-cmp-6276-survivor-attach");

    // Original: Cover (H_cov) | Alpha + inline break (inherits H_cov, own=None) | Beta, Gamma (H_end).
    let mut base = Document::new();
    let h_cov = add_hf(&mut base, false, "Deleted Cover Header");
    let h_end = add_hf(&mut base, false, "Final Section Header");
    let mut p_alpha = Paragraph::with_text("Alpha", CharProps::default());
    p_alpha.section = Some(Box::new(SectionProps::default())); // inherits H_cov
    base.body = vec![
        text_para("Cover"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_cov), ..Default::default() }, ..Default::default() }),
        Arc::new(Block::Para(p_alpha)),
        text_para("Beta"),
        text_para("Gamma"),
    ];
    base.last_section.headers.default = Some(h_end);

    // Revised: deletes Cover, moves inline break from Alpha to Beta, and gives Beta's section a
    // distinct explicit header and footer.
    let mut rev = Document::new();
    let rh_new = add_hf(&mut rev, false, "Moved Section Explicit Header");
    let rf_new = add_hf(&mut rev, true, "Moved Section Explicit Footer");
    let rh_end = add_hf(&mut rev, false, "Final Section Header");
    let mut p_beta = Paragraph::with_text("Beta", CharProps::default());
    p_beta.section = Some(Box::new(SectionProps {
        headers: HeaderSet { default: Some(rh_new), ..Default::default() },
        footers: HeaderSet { default: Some(rf_new), ..Default::default() },
        ..Default::default()
    }));
    rev.body = vec![text_para("Alpha"), Arc::new(Block::Para(p_beta)), text_para("Gamma")];
    rev.last_section.headers.default = Some(rh_end);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "survivor-attach", base.clone(), &rev);
    for (label, doc) in [("surv-mem", &compared), ("surv-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // Alpha's deleted break must NOT receive the gained header/footer.
        let alpha_del = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.plain_text().contains("Alpha") && p.section.is_some())
            .expect("Alpha retains its deleted original break");
        assert!(alpha_del.mark.del.is_some(), "{label}: Alpha break is marked deleted");
        let alpha_sec = alpha_del.section.as_ref().unwrap();
        assert_eq!(alpha_sec.headers.default, None, "{label}: gained header must never attach to deleted break");
        assert_eq!(alpha_sec.footers.default, None, "{label}: gained footer must never attach to deleted break");

        // Surviving inserted break (no del mark, carries ins mark) holds the adopted header/footer.
        let ins_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.del.is_none() && p.mark.ins.is_some())
            .expect("surviving inserted break exists");
        let ins_sec = ins_brk.section.as_ref().unwrap();
        assert_part_wholly_inserted(
            doc,
            ins_sec.headers.default.expect("inserted break carries gained header"),
            "Moved Section Explicit Header",
            label,
        );
        assert_part_wholly_inserted(
            doc,
            ins_sec.footers.default.expect("inserted break carries gained footer"),
            "Moved Section Explicit Footer",
            label,
        );

        // Cover header is marked wholly deleted.
        let cov_hdr = doc.sections()[0].1.headers.default.expect("Cover keeps deleted header");
        assert_part_wholly_deleted(doc, cov_hdr, label);
    }

    let accepted = resolve_and_roundtrip(&tmp, "survivor-attach", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&accepted, "surv-acc");
    assert_eq!(accepted.sections().len(), 2);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert!(accepted.body[1].as_para().unwrap().section.is_some(), "Accept All places break on Beta");
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Moved Section Explicit Header", "surv-acc-h");
    assert_part_live(&accepted, accepted.sections()[0].1.footers.default.unwrap(), "Moved Section Explicit Footer", "surv-acc-f");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Final Section Header", "surv-acc-end");

    let rejected = resolve_and_roundtrip(&tmp, "survivor-attach", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rejected, "surv-rej");
    assert_eq!(rejected.sections().len(), 3);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert!(!stored_hf_ids(&rejected).iter().any(|&id| live_part_text(&rejected, id).contains("Moved Section Explicit")));
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "Deleted Cover Header", "surv-rej-cov");
    assert_eq!(rejected.sections()[1].1.headers.default, None, "Reject All restores Alpha's inherited state");
    assert_eq!(rejected.sections()[1].1.footers.default, None, "Reject All restores Alpha's empty footer");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Final Section Header", "surv-rej-end");
}

/// #6276 (PR #8096 thread 4754436828): Section deletion detection must come from deleted breaks in
/// the body trace rather than net section counts, so equal-count delete+insert swaps (3 -> 3) and
/// net-increase swaps (3 -> 4) still mark deleted sections' exclusive headers/footers deleted and
/// adopt inserted sections' headers/footers cleanly across Accept All and Reject All.
#[test]
fn equal_and_increased_section_count_delete_insert_swaps_mark_deleted_and_adopt_inserted() {
    let tmp = TempTestDir::new("wc-cmp-6276-delete-insert-swap");

    // Case A (3 -> 3): lose middle section (exclusive header + footer), gain leading section.
    let mut base_a = Document::new();
    let h0 = add_hf(&mut base_a, false, "Orig Sec 0 Header");
    let h1 = add_hf(&mut base_a, false, "Deleted Middle Header");
    let f1 = add_hf(&mut base_a, true, "Deleted Middle Footer");
    let h2 = add_hf(&mut base_a, false, "Orig Final Header");
    base_a.body = vec![
        text_para("Keep A1"),
        text_para("Keep A2"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..Default::default() }),
        text_para("Drop Middle"),
        break_para(SectionProps {
            headers: HeaderSet { default: Some(h1), ..Default::default() },
            footers: HeaderSet { default: Some(f1), ..Default::default() },
            ..Default::default()
        }),
        text_para("Keep End"),
    ];
    base_a.last_section.headers.default = Some(h2);

    let mut rev_a = Document::new();
    let r_lead_h = add_hf(&mut rev_a, false, "Inserted Lead Header");
    let r_lead_f = add_hf(&mut rev_a, true, "Inserted Lead Footer");
    let rh0 = add_hf(&mut rev_a, false, "Orig Sec 0 Header");
    let rh2 = add_hf(&mut rev_a, false, "Orig Final Header");
    rev_a.body = vec![
        text_para("New Lead"),
        break_para(SectionProps {
            headers: HeaderSet { default: Some(r_lead_h), ..Default::default() },
            footers: HeaderSet { default: Some(r_lead_f), ..Default::default() },
            ..Default::default()
        }),
        text_para("Keep A1"),
        text_para("Keep A2"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    rev_a.last_section.headers.default = Some(rh2);
    assert_eq!(base_a.sections().len(), rev_a.sections().len());

    let (cmp_a, rt_a) = compare_and_roundtrip(&tmp, "swap-eq-mid", base_a.clone(), &rev_a);
    for (label, doc) in [("eq-mid-mem", &cmp_a), ("eq-mid-rt", &rt_a)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let del_brk =
            doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.section.is_some() && p.mark.del.is_some()).expect("deleted middle break present");
        let del_sec = del_brk.section.as_ref().unwrap();
        assert_part_wholly_deleted(doc, del_sec.headers.default.expect("deleted middle header ref"), label);
        assert_part_wholly_deleted(doc, del_sec.footers.default.expect("deleted middle footer ref"), label);

        let ins_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.ins.is_some() && p.mark.del.is_none())
            .expect("inserted leading break present");
        let ins_sec = ins_brk.section.as_ref().unwrap();
        assert_part_wholly_inserted(doc, ins_sec.headers.default.expect("inserted lead header"), "Inserted Lead Header", label);
        assert_part_wholly_inserted(doc, ins_sec.footers.default.expect("inserted lead footer"), "Inserted Lead Footer", label);
    }

    let acc_a = resolve_and_roundtrip(&tmp, "swap-eq-mid", rt_a.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_a, "eq-mid-acc");
    assert_eq!(acc_a.sections().len(), 3);
    assert_eq!(acc_a.plain_text(StoryRef::Body), rev_a.plain_text(StoryRef::Body));
    assert!(!stored_hf_ids(&acc_a).iter().any(|&id| live_part_text(&acc_a, id).contains("Deleted Middle")));
    assert_part_live(&acc_a, acc_a.sections()[0].1.headers.default.unwrap(), "Inserted Lead Header", "eq-mid-acc-h0");
    assert_part_live(&acc_a, acc_a.sections()[0].1.footers.default.unwrap(), "Inserted Lead Footer", "eq-mid-acc-f0");
    assert_part_live(&acc_a, acc_a.sections()[1].1.headers.default.unwrap(), "Orig Sec 0 Header", "eq-mid-acc-h1");
    assert_part_live(&acc_a, acc_a.last_section.headers.default.unwrap(), "Orig Final Header", "eq-mid-acc-h2");

    let rej_a = resolve_and_roundtrip(&tmp, "swap-eq-mid", rt_a, false);
    assert_no_dangling_or_orphaned_hf(&rej_a, "eq-mid-rej");
    assert_eq!(rej_a.sections().len(), 3);
    assert_eq!(rej_a.plain_text(StoryRef::Body), base_a.plain_text(StoryRef::Body));
    assert!(!stored_hf_ids(&rej_a).iter().any(|&id| live_part_text(&rej_a, id).contains("Inserted Lead")));
    assert_part_live(&rej_a, rej_a.sections()[0].1.headers.default.unwrap(), "Orig Sec 0 Header", "eq-mid-rej-h0");
    assert_part_live(&rej_a, rej_a.sections()[1].1.headers.default.unwrap(), "Deleted Middle Header", "eq-mid-rej-h1");
    assert_part_live(&rej_a, rej_a.sections()[1].1.footers.default.unwrap(), "Deleted Middle Footer", "eq-mid-rej-f1");
    assert_part_live(&rej_a, rej_a.last_section.headers.default.unwrap(), "Orig Final Header", "eq-mid-rej-h2");

    // Case B (3 -> 3): lose FINAL section (exclusive header, `title_page = false`) and gain a
    // leading section while surviving section 1 (`title_page = true`) becomes the new final section.
    let mut base_b = Document::new();
    let bh0 = add_hf(&mut base_b, false, "Sec A Header");
    let bh1 = add_hf(&mut base_b, false, "Sec B Header");
    let bh2 = add_hf(&mut base_b, false, "Deleted Final Header");
    base_b.body = vec![
        text_para("Keep A"),
        break_para(SectionProps { headers: HeaderSet { default: Some(bh0), ..Default::default() }, ..Default::default() }),
        text_para("Keep B"),
        break_para(SectionProps { title_page: true, headers: HeaderSet { default: Some(bh1), ..Default::default() }, ..Default::default() }),
        text_para("Drop End"),
    ];
    base_b.last_section.headers.default = Some(bh2);

    let mut rev_b = Document::new();
    let rb_lead = add_hf(&mut rev_b, false, "Lead B Header");
    let rbh0 = add_hf(&mut rev_b, false, "Sec A Header");
    let rbh1 = add_hf(&mut rev_b, false, "Sec B Header");
    rev_b.body = vec![
        text_para("New Lead B"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rb_lead), ..Default::default() }, ..Default::default() }),
        text_para("Keep A"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rbh0), ..Default::default() }, ..Default::default() }),
        text_para("Keep B"),
    ];
    rev_b.last_section.title_page = true;
    rev_b.last_section.headers.default = Some(rbh1);

    let (cmp_b, rt_b) = compare_and_roundtrip(&tmp, "swap-eq-final", base_b.clone(), &rev_b);
    for (label, doc) in [("eq-fin-mem", &cmp_b), ("eq-fin-rt", &rt_b)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_part_wholly_deleted(doc, doc.last_section.headers.default.expect("last_section retains deleted header"), label);
        assert!(doc.last_section.fmt_change.is_some(), "{label}: last_section tracks title_page change");
    }
    let acc_b = resolve_and_roundtrip(&tmp, "swap-eq-final", rt_b.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_b, "eq-fin-acc");
    assert_eq!(acc_b.sections().len(), 3);
    assert!(acc_b.last_section.title_page);
    assert!(!stored_hf_ids(&acc_b).iter().any(|&id| live_part_text(&acc_b, id).contains("Deleted Final")));
    assert_part_live(&acc_b, acc_b.sections()[0].1.headers.default.unwrap(), "Lead B Header", "eq-fin-acc-0");
    assert_part_live(&acc_b, acc_b.sections()[1].1.headers.default.unwrap(), "Sec A Header", "eq-fin-acc-1");
    assert_part_live(&acc_b, acc_b.last_section.headers.default.unwrap(), "Sec B Header", "eq-fin-acc-2");

    let rej_b = resolve_and_roundtrip(&tmp, "swap-eq-final", rt_b, false);
    assert_no_dangling_or_orphaned_hf(&rej_b, "eq-fin-rej");
    assert_eq!(rej_b.sections().len(), 3);
    assert!(!rej_b.last_section.title_page);
    assert_part_live(&rej_b, rej_b.sections()[0].1.headers.default.unwrap(), "Sec A Header", "eq-fin-rej-0");
    assert_part_live(&rej_b, rej_b.sections()[1].1.headers.default.unwrap(), "Sec B Header", "eq-fin-rej-1");
    assert_part_live(&rej_b, rej_b.last_section.headers.default.unwrap(), "Deleted Final Header", "eq-fin-rej-2");

    // Case C (3 -> 4, net section INCREASE): lose middle section and gain two leading sections.
    let mut rev_c = Document::new();
    let rc_l1 = add_hf(&mut rev_c, false, "Lead One Header");
    let rc_l2 = add_hf(&mut rev_c, false, "Lead Two Header");
    let rc_h0 = add_hf(&mut rev_c, false, "Orig Sec 0 Header");
    let rc_h2 = add_hf(&mut rev_c, false, "Orig Final Header");
    rev_c.body = vec![
        text_para("Lead One"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rc_l1), ..Default::default() }, ..Default::default() }),
        text_para("Lead Two"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rc_l2), ..Default::default() }, ..Default::default() }),
        text_para("Keep A1"),
        text_para("Keep A2"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rc_h0), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    rev_c.last_section.headers.default = Some(rc_h2);

    let (_, rt_c) = compare_and_roundtrip(&tmp, "swap-inc-mid", base_a.clone(), &rev_c);
    assert_no_dangling_or_orphaned_hf(&rt_c, "inc-mid-rt");
    let acc_c = resolve_and_roundtrip(&tmp, "swap-inc-mid", rt_c.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_c, "inc-mid-acc");
    assert_eq!(acc_c.sections().len(), 4);
    assert!(!stored_hf_ids(&acc_c).iter().any(|&id| live_part_text(&acc_c, id).contains("Deleted Middle")));
    assert_part_live(&acc_c, acc_c.sections()[0].1.headers.default.unwrap(), "Lead One Header", "inc-mid-acc-0");
    assert_part_live(&acc_c, acc_c.sections()[1].1.headers.default.unwrap(), "Lead Two Header", "inc-mid-acc-1");
    assert_part_live(&acc_c, acc_c.sections()[2].1.headers.default.unwrap(), "Orig Sec 0 Header", "inc-mid-acc-2");
    assert_part_live(&acc_c, acc_c.last_section.headers.default.unwrap(), "Orig Final Header", "inc-mid-acc-3");

    let rej_c = resolve_and_roundtrip(&tmp, "swap-inc-mid", rt_c, false);
    assert_no_dangling_or_orphaned_hf(&rej_c, "inc-mid-rej");
    assert_eq!(rej_c.sections().len(), 3);
    assert_eq!(rej_c.plain_text(StoryRef::Body), base_a.plain_text(StoryRef::Body));
    assert_part_live(&rej_c, rej_c.sections()[1].1.headers.default.unwrap(), "Deleted Middle Header", "inc-mid-rej-1");
}

/// #6276 (PR #8096 thread 4754436828): When a deleted original section sits inside an inserted
/// replacement section's merge window with no shared body blocks and a different header, alignment
/// must not spuriously pair them on empty-slot agreement alone: the deleted section's header must
/// be marked deleted and the replacement section must adopt its own revised header.
#[test]
fn replaced_leading_section_with_different_header_does_not_spuriously_reuse_deleted_header() {
    let tmp = TempTestDir::new("wc-cmp-6276-replace-lead");

    let mut base = Document::new();
    let h_old = add_hf(&mut base, false, "Old Deleted Header");
    let h_end = add_hf(&mut base, false, "End Header");
    let mut p_old = Paragraph::with_text("Old Inline Section", CharProps::default());
    p_old.section = Some(Box::new(SectionProps { headers: HeaderSet { default: Some(h_old), ..Default::default() }, ..Default::default() }));
    base.body = vec![Arc::new(Block::Para(p_old)), text_para("Keep End")];
    base.last_section.headers.default = Some(h_end);

    let mut rev = Document::new();
    let rh_new = add_hf(&mut rev, false, "New Replacement Header");
    let rh_end = add_hf(&mut rev, false, "End Header");
    let mut tbl = wordcraft_doc::table::Table::new(1, 1, 720.0);
    tbl.rows[0].cells[0].blocks = vec![text_para("Replacement Table")];
    rev.body = vec![
        Arc::new(Block::Table(tbl)),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_new), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    rev.last_section.headers.default = Some(rh_end);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "replace-lead", base.clone(), &rev);
    for (label, doc) in [("rep-mem", &compared), ("rep-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let del_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.del.is_some())
            .expect("deleted original break present");
        assert_part_wholly_deleted(doc, del_brk.section.as_ref().unwrap().headers.default.expect("old header ref"), label);

        let ins_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.ins.is_some() && p.mark.del.is_none())
            .expect("inserted replacement break present");
        assert_part_wholly_inserted(
            doc,
            ins_brk.section.as_ref().unwrap().headers.default.expect("replacement adopts header"),
            "New Replacement Header",
            label,
        );
    }

    let acc = resolve_and_roundtrip(&tmp, "replace-lead", reopened.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc, "rep-acc");
    assert_eq!(acc.sections().len(), 2);
    assert!(!stored_hf_ids(&acc).iter().any(|&id| live_part_text(&acc, id).contains("Old Deleted Header")));
    assert_part_live(&acc, acc.sections()[0].1.headers.default.unwrap(), "New Replacement Header", "rep-acc-0");
    assert_part_live(&acc, acc.last_section.headers.default.unwrap(), "End Header", "rep-acc-1");

    let rej = resolve_and_roundtrip(&tmp, "replace-lead", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rej, "rep-rej");
    assert_eq!(rej.sections().len(), 2);
    assert!(!stored_hf_ids(&rej).iter().any(|&id| live_part_text(&rej, id).contains("New Replacement Header")));
    assert_part_live(&rej, rej.sections()[0].1.headers.default.unwrap(), "Old Deleted Header", "rep-rej-0");
    assert_part_live(&rej, rej.last_section.headers.default.unwrap(), "End Header", "rep-rej-1");
}

/// #6276 CR4 finding 1 control: when Compare deletes the final section (C) in `[A (live H_A),
/// B (inherits H_A), C (H_C)]` -> `[A (live H_A), B (inherits H_A)]`, Compare records explicit
/// final-slot removal evidence so Accept All strips `H_C` and lets the surviving final section
/// inherit `H_A` (matching revised), while Reject All restores all three sections and `H_C`.
#[test]
fn deleted_final_section_after_inheriting_middle_section_strips_final_header_on_accept() {
    let tmp = TempTestDir::new("wc-cmp-6276-final-after-inherit");

    let mut base = Document::new();
    let h_a = add_hf(&mut base, false, "A Header");
    let h_c = add_hf(&mut base, false, "Final Override Header");
    base.body = vec![
        text_para("Section A body text."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body text."),
        break_para(SectionProps::default()),
        text_para("Deleted final body text."),
    ];
    base.last_section.headers.default = Some(h_c);

    let mut rev = Document::new();
    let rh_a = add_hf(&mut rev, false, "A Header");
    rev.body = vec![
        text_para("Section A body text."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body text."),
    ];

    let (compared, reopened) = compare_and_roundtrip(&tmp, "final-inherit", base, &rev);
    for (label, doc) in [("cmp-mem", &compared), ("cmp-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let final_id = doc.last_section.headers.default.expect("deleted final header tracked on last_section");
        assert_part_wholly_deleted(doc, final_id, label);
    }

    for (label, doc) in [("acc-mem", compared.clone()), ("acc-rt", reopened.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 2, "{label}: two sections survive");
        let s0_hdr = acc.sections()[0].1.headers.default.expect("section A keeps header");
        assert_part_live(&acc, s0_hdr, "A Header", label);
        assert_eq!(acc.last_section.headers.default, None, "{label}: final section inherits A's header");
        assert_eq!(stored_hf_ids(&acc).len(), 1, "{label}: deleted final header part stripped");
        assert!(crate::cmd::insert::compare_hf_state(&acc).is_none(), "{label}: marker cleaned up");
    }

    let rej = resolve_and_roundtrip(&tmp, "rej-rt", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rej, "rej-rt");
    assert_eq!(rej.sections().len(), 3, "Reject All restores all three sections");
    assert_part_live(&rej, rej.sections()[0].1.headers.default.unwrap(), "A Header", "rej-a");
    assert_eq!(rej.sections()[1].1.headers.default, None, "Reject All keeps section B inheriting");
    assert_part_live(&rej, rej.last_section.headers.default.unwrap(), "Final Override Header", "rej-c");
    assert!(crate::cmd::insert::compare_hf_state(&rej).is_none(), "Reject All cleans up marker");
}

/// #6276 CR4 finding 2: when a surviving non-final section matched to the revised final section
/// gains a new header/footer (`New Final`) while `doc.last_section` still carries a deleted
/// header/footer (`Old Final`), Compare must track both references until resolution so Accept All
/// installs `New Final` and Reject All restores `Old Final` (while keeping the empty-slot path).
#[test]
fn gained_final_header_survives_when_deleted_final_header_occupies_slot() {
    let tmp = TempTestDir::new("wc-cmp-6276-gained-final-occupied");

    // Case 1: Original `[no header] / [Old Final]` -> Revised `[New Final]`.
    let mut base = Document::new();
    let h_old = add_hf(&mut base, false, "Old Final Header");
    base.body = vec![text_para("Keep section zero body."), break_para(SectionProps::default()), text_para("Deleted final body.")];
    base.last_section.headers.default = Some(h_old);

    let mut rev = Document::new();
    let h_new = add_hf(&mut rev, false, "New Final Header");
    rev.body = vec![text_para("Keep section zero body.")];
    rev.last_section.headers.default = Some(h_new);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "occupied", base, &rev);
    for (label, doc) in [("occ-mem", &compared), ("occ-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let old_id = doc.last_section.headers.default.expect("Old Final tracked on last_section");
        assert_part_wholly_deleted(doc, old_id, label);
        let del_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.del.is_some())
            .expect("deleted break carries gained New Final");
        let new_id = del_brk.section.as_ref().unwrap().headers.default.expect("New Final tracked on deleted break");
        assert_ne!(old_id, new_id, "{label}: distinct parts tracked for Old Final and New Final");
        assert_part_wholly_inserted(doc, new_id, "New Final Header", label);
    }

    for (label, doc) in [("occ-acc-mem", compared.clone()), ("occ-acc-rt", reopened.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 1, "{label}: merged into one final section");
        let hdr_id = acc.last_section.headers.default.expect("Accept All installs New Final");
        assert_part_live(&acc, hdr_id, "New Final Header", label);
        assert_eq!(stored_hf_ids(&acc).len(), 1, "{label}: Old Final stripped");
    }

    for (label, doc) in [("occ-rej-mem", compared), ("occ-rej-rt", reopened)] {
        let rej = resolve_and_roundtrip(&tmp, label, doc, false);
        assert_no_dangling_or_orphaned_hf(&rej, label);
        assert_eq!(rej.sections().len(), 2, "{label}: Reject All restores two sections");
        assert_eq!(rej.sections()[0].1.headers.default, None, "{label}: section 0 restored without header");
        let hdr_id = rej.last_section.headers.default.expect("Reject All restores Old Final");
        assert_part_live(&rej, hdr_id, "Old Final Header", label);
        assert_eq!(stored_hf_ids(&rej).len(), 1, "{label}: New Final stripped");
    }

    // Case 2: Intervening deleted section with a protected shared header must not overwrite the
    // gained `New Final` on Accept All.
    let mut base_shared = Document::new();
    let h_shared = add_hf(&mut base_shared, false, "Shared Header");
    let h_old2 = add_hf(&mut base_shared, false, "Old Final 2");
    base_shared.body = vec![
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_shared), ..Default::default() }, ..Default::default() }),
        text_para("Section B surviving body."),
        break_para(SectionProps::default()),
        text_para("Section C deleted body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_shared), ..Default::default() }, ..Default::default() }),
        text_para("Section D deleted final body."),
    ];
    base_shared.last_section.headers.default = Some(h_old2);

    let mut rev_shared = Document::new();
    let rh_shared = add_hf(&mut rev_shared, false, "Shared Header");
    let rh_new2 = add_hf(&mut rev_shared, false, "New Final 2");
    rev_shared.body = vec![
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_shared), ..Default::default() }, ..Default::default() }),
        text_para("Section B surviving body."),
    ];
    rev_shared.last_section.headers.default = Some(rh_new2);

    let (_, reopened_shared) = compare_and_roundtrip(&tmp, "occ-shared", base_shared, &rev_shared);
    let acc_shared = resolve_and_roundtrip(&tmp, "occ-shared-acc", reopened_shared.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_shared, "occ-shared-acc");
    assert_eq!(acc_shared.sections().len(), 2);
    assert_part_live(&acc_shared, acc_shared.sections()[0].1.headers.default.unwrap(), "Shared Header", "occ-shared-acc-0");
    assert_part_live(&acc_shared, acc_shared.last_section.headers.default.unwrap(), "New Final 2", "occ-shared-acc-1");

    let rej_shared = resolve_and_roundtrip(&tmp, "occ-shared-rej", reopened_shared, false);
    assert_no_dangling_or_orphaned_hf(&rej_shared, "occ-shared-rej");
    assert_eq!(rej_shared.sections().len(), 4);
    assert_eq!(rej_shared.sections()[1].1.headers.default, None);
    assert_part_live(&rej_shared, rej_shared.last_section.headers.default.unwrap(), "Old Final 2", "occ-shared-rej-3");

    // Case 3: Empty-slot control (`[no header] / [no header]` -> `[New Final]`) still attaches
    // directly to `doc.last_section`.
    let mut base_empty = Document::new();
    base_empty.body = vec![text_para("Keep section zero body."), break_para(SectionProps::default()), text_para("Deleted final body.")];

    let (cmp_empty, rt_empty) = compare_and_roundtrip(&tmp, "empty-slot", base_empty, &rev);
    for (label, doc) in [("emp-mem", &cmp_empty), ("emp-rt", &rt_empty)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let id = doc.last_section.headers.default.expect("empty-slot path attaches directly to last_section");
        assert_part_wholly_inserted(doc, id, "New Final Header", label);
    }
    let acc_empty = resolve_and_roundtrip(&tmp, "emp-acc", rt_empty.clone(), true);
    assert_part_live(&acc_empty, acc_empty.last_section.headers.default.unwrap(), "New Final Header", "emp-acc");
    let rej_empty = resolve_and_roundtrip(&tmp, "emp-rej", rt_empty, false);
    assert_eq!(rej_empty.last_section.headers.default, None);
    assert!(stored_hf_ids(&rej_empty).is_empty());

    // Case 4: Inline section break on surviving section 0 (`[inline break, no header] / [Old Final]`
    // -> `[New Final]`) also round-trips Accept All and Reject All cleanly.
    let mut base_inline = Document::new();
    let h_old_inline = add_hf(&mut base_inline, false, "Old Inline Final");
    let mut p_inline = Paragraph::with_text("Keep section zero body.", CharProps::default());
    p_inline.section = Some(Box::new(SectionProps::default()));
    base_inline.body = vec![Arc::new(Block::Para(p_inline)), text_para("Deleted final body.")];
    base_inline.last_section.headers.default = Some(h_old_inline);

    let (_, rt_inline) = compare_and_roundtrip(&tmp, "occ-inline", base_inline, &rev);
    assert_no_dangling_or_orphaned_hf(&rt_inline, "occ-inline-rt");
    let acc_inline = resolve_and_roundtrip(&tmp, "occ-inline-acc", rt_inline.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_inline, "occ-inline-acc");
    assert_eq!(acc_inline.sections().len(), 1);
    assert_part_live(&acc_inline, acc_inline.last_section.headers.default.unwrap(), "New Final Header", "occ-inline-acc");
    let rej_inline = resolve_and_roundtrip(&tmp, "occ-inline-rej", rt_inline, false);
    assert_no_dangling_or_orphaned_hf(&rej_inline, "occ-inline-rej");
    assert_eq!(rej_inline.sections().len(), 2);
    assert_eq!(rej_inline.sections()[0].1.headers.default, None);
    assert_part_live(&rej_inline, rej_inline.last_section.headers.default.unwrap(), "Old Inline Final", "occ-inline-rej");
}

/// #6276 CR4 finding 3: plain-text compare against `"Keep"` on `"Cover / empty break / Keep"`
/// (where Cover owns an explicit header and Final inherits it) must preserve the surviving final
/// section's effective inherited header when its deleted owner merges into it; document compare
/// against a headerless revised DOCX must still require an explicit revised reference and delete it.
#[test]
fn plain_text_compare_preserves_inherited_header_when_owner_merges_into_survivor() {
    let tmp = TempTestDir::new("wc-cmp-6276-plain-inherit");

    let mut base = Document::new();
    let h_cover = add_hf(&mut base, false, "Cover Inherited Header");
    base.body = vec![
        text_para("Cover"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_cover), ..Default::default() }, ..Default::default() }),
        text_para("Keep"),
    ];
    // Final section inherits `h_cover` (`headers.default == None`).

    // Part A: Plain-text revised input `"Keep"` preserves the inherited header across Compare,
    // Accept All, and Reject All (both in-memory and DOCX round-tripped).
    let mut s = Session::new(base.clone());
    s.run("review.compare", &json!({"text": "Keep", "showIn": "new"})).unwrap();
    let cmp_path = tmp.path("plain-inherit-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();

    for (label, doc) in [("plain-mem", &s.doc), ("plain-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let brk_hdr = doc.sections()[0].1.headers.default.expect("cover break keeps inherited header reference");
        assert_part_live(doc, brk_hdr, "Cover Inherited Header", label);
    }

    for (label, doc) in [("plain-acc-mem", s.doc.clone()), ("plain-acc-rt", reopened.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 1, "{label}: single surviving section");
        assert_eq!(acc.plain_text(StoryRef::Body), "Keep", "{label}: surviving body text");
        let hdr_id = acc.last_section.headers.default.expect("Accept All preserves inherited header on survivor");
        assert_part_live(&acc, hdr_id, "Cover Inherited Header", label);
    }

    let rej = resolve_and_roundtrip(&tmp, "plain-rej", reopened, false);
    assert_no_dangling_or_orphaned_hf(&rej, "plain-rej");
    assert_eq!(rej.sections().len(), 2, "Reject All restores original two sections");
    assert_part_live(&rej, rej.sections()[0].1.headers.default.unwrap(), "Cover Inherited Header", "plain-rej-0");
    assert_eq!(rej.last_section.headers.default, None, "Reject All restores link-to-previous on final section");

    // Part B: Document compare control (revised DOCX with `"Keep"` and no header) still marks the
    // deleted owner's header deleted and strips it on Accept All.
    let mut rev_doc = Document::new();
    rev_doc.body = vec![text_para("Keep")];
    let (_, rt_doc) = compare_and_roundtrip(&tmp, "doc-control", base, &rev_doc);
    let ctrl_hdr = rt_doc.sections()[0].1.headers.default.expect("deleted owner header tracked");
    assert_part_wholly_deleted(&rt_doc, ctrl_hdr, "doc-control-cmp");
    let acc_doc = resolve_and_roundtrip(&tmp, "doc-control-acc", rt_doc, true);
    assert_eq!(acc_doc.last_section.headers.default, None, "document compare strips headerless revised slot");
    assert!(stored_hf_ids(&acc_doc).is_empty(), "document compare leaves no header part");
}

/// #6276 CR4 finding 6: `section_index_for_block` resolves the first inclusive section via binary
/// search over ordered `end_block` values across boundary cases (including trailing section break
/// sharing `end_block` with `last_section`, out-of-range clamping, and 10k sections x 10k blocks).
#[test]
fn section_index_for_block_binary_search_handles_boundaries_and_10k_sections() {
    // Boundary case: body ends on a section break paragraph so the penultimate section and
    // `last_section` share the same `end_block`; lookup must return the first inclusive match.
    let trailing_break_body = vec![text_para("S0"), break_para(SectionProps::default()), text_para("S1"), break_para(SectionProps::default())];
    // Sections: sec0 ends at 1, sec1 ends at 3, last_section ends at 3.
    let got = compare::test_section_index_for_blocks(&trailing_break_body, &[0, 1, 2, 3, 4, 99]);
    assert_eq!(got, vec![0, 0, 1, 1, 2, 2], "first inclusive match for shared trailing end_block and clamped OOB");

    // Single section (no breaks).
    let single_body = vec![text_para("Only0"), text_para("Only1")];
    assert_eq!(compare::test_section_index_for_blocks(&single_body, &[0, 1, 5]), vec![0, 0, 0]);

    // Scale case: 10,000 sections (each 1 text block + 1 break block) queried for all 20,001 blocks.
    const SECS: usize = 10_000;
    let mut big_body = Vec::with_capacity(SECS * 2 + 1);
    for _ in 0..SECS {
        big_body.push(text_para("p"));
        big_body.push(break_para(SectionProps::default()));
    }
    big_body.push(text_para("last"));
    let queries: Vec<usize> = (0..big_body.len()).collect();
    let results = compare::test_section_index_for_blocks(&big_body, &queries);
    assert_eq!(results.len(), big_body.len());
    for (block_idx, &sec_idx) in results.iter().enumerate() {
        let expected = (block_idx / 2).min(SECS);
        assert_eq!(sec_idx, expected, "block {block_idx} maps to section {expected}");
    }
}

/// Builds a paragraph containing a group of two shapes at distinct positions `(0, 0)` and
/// `(200, 0)` with optional text-box stories `left_story` and `right_story`.
fn grouped_two_shape_para(left_story: Option<u32>, right_story: Option<u32>) -> Arc<Block> {
    let make_shape = |story: Option<u32>| wordcraft_doc::para::InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 100.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let group = wordcraft_doc::para::InlineObject::Group {
        w: 300.0,
        h: 40.0,
        float: Default::default(),
        ch_w: 300.0,
        ch_h: 40.0,
        children: vec![
            wordcraft_doc::para::GroupChild { x: 0.0, y: 0.0, obj: make_shape(left_story) },
            wordcraft_doc::para::GroupChild { x: 200.0, y: 0.0, obj: make_shape(right_story) },
        ],
        canvas: None,
    };
    let mut p = Paragraph::new();
    p.insert_object(0, group, &CharProps::default()).unwrap();
    Arc::new(Block::Para(p))
}

/// Extracts `(left_story_text, right_story_text)` from the two-shape group in header `part_id`.
fn grouped_header_story_texts(doc: &Document, part_id: u32) -> (Option<String>, Option<String>) {
    let part = doc.parts.get(&part_id).expect("header part exists");
    let children = part
        .blocks
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .find_map(|o| match o {
            wordcraft_doc::para::InlineObject::Group { children, .. } => Some(children),
            _ => None,
        })
        .expect("header contains group");
    assert_eq!(children.len(), 2, "group retains two child shapes");
    let text_of = |child: &wordcraft_doc::para::GroupChild| match &child.obj {
        wordcraft_doc::para::InlineObject::Shape { story: Some(id), .. } => Some(live_part_text(doc, *id)),
        wordcraft_doc::para::InlineObject::Shape { story: None, .. } => None,
        other => panic!("unexpected group child: {other:?}"),
    };
    (text_of(&children[0]), text_of(&children[1]))
}

/// #6276 CR5 finding 1 (thread 4794573117): moving a text-box story from one shape in a header
/// group to another shape at a different position must change the header signature so Compare
/// adopts the revised header instead of reusing the deleted cover's header, while identical
/// content on the same shape with a different raw story ID still reuses.
#[test]
fn header_group_shape_story_ownership_distinguishes_moved_story_and_reuses_same_shape() {
    let tmp = TempTestDir::new("wc-cmp-6276-group-story-owner");

    let mut base = Document::new();
    let tb_left = base.add_part(PartKind::TextBox, vec![text_para("Banner")]);
    let h_orig = base.add_part(PartKind::Header, vec![grouped_two_shape_para(Some(tb_left), None)]);
    base.body = vec![
        text_para("Cover"),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_orig), ..Default::default() }, ..Default::default() }),
        text_para("Body"),
    ];

    // Case A: story moved from left shape to right shape in revised.
    let mut rev_moved = Document::new();
    let tb_right = rev_moved.add_part(PartKind::TextBox, vec![text_para("Banner")]);
    let h_moved = rev_moved.add_part(PartKind::Header, vec![grouped_two_shape_para(None, Some(tb_right))]);
    rev_moved.body = vec![text_para("Body")];
    rev_moved.last_section.headers.default = Some(h_moved);

    let sig_moved = compare::test_section_sig_stats(&base, &rev_moved, true);
    assert!(sig_moved.direct_eq_matches_interned);
    assert_ne!(
        sig_moved.orig_eff_sigs[0][0], sig_moved.rev_eff_sigs[0][0],
        "moving text-box story from left shape to right shape must produce distinct header signatures"
    );

    let (cmp_moved, rt_moved) = compare_and_roundtrip(&tmp, "group-moved", base.clone(), &rev_moved);
    for (label, doc) in [("moved-mem", &cmp_moved), ("moved-rt", &rt_moved)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let old_id = doc.sections()[0].1.headers.default.expect("cover keeps original header");
        let new_id = doc.last_section.headers.default.expect("survivor adopts revised header");
        assert_ne!(old_id, new_id, "{label}: moved story must not reuse deleted cover header");
        assert_part_wholly_deleted(doc, old_id, label);
    }

    for (label, doc) in [("moved-acc-mem", cmp_moved.clone()), ("moved-acc-rt", rt_moved.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 1);
        let hdr_id = acc.last_section.headers.default.expect("Accept All keeps revised header");
        assert_eq!(grouped_header_story_texts(&acc, hdr_id), (None, Some("Banner".to_string())), "{label}: Accept All shows text in the right shape");
    }

    let rej_moved = resolve_and_roundtrip(&tmp, "moved-rej-rt", rt_moved, false);
    assert_no_dangling_or_orphaned_hf(&rej_moved, "moved-rej-rt");
    assert_eq!(rej_moved.sections().len(), 2);
    assert_eq!(rej_moved.last_section.headers.default, None);
    assert_eq!(
        grouped_header_story_texts(&rej_moved, rej_moved.sections()[0].1.headers.default.unwrap()),
        (Some("Banner".to_string()), None),
        "Reject All restores text in the left shape"
    );

    // Case B: control — identical content on the SAME (left) shape with a different raw story ID
    // must still reuse the deleted cover's header part.
    let mut rev_same = Document::new();
    let _pad_tb = rev_same.add_part(PartKind::TextBox, vec![text_para("Unused")]);
    let tb_same = rev_same.add_part(PartKind::TextBox, vec![text_para("Banner")]);
    assert_ne!(tb_left, tb_same, "distinct raw story IDs");
    let h_same = rev_same.add_part(PartKind::Header, vec![grouped_two_shape_para(Some(tb_same), None)]);
    rev_same.body = vec![text_para("Body")];
    rev_same.last_section.headers.default = Some(h_same);

    let sig_same = compare::test_section_sig_stats(&base, &rev_same, true);
    assert!(sig_same.direct_eq_matches_interned);
    assert_eq!(
        sig_same.orig_eff_sigs[0][0], sig_same.rev_eff_sigs[0][0],
        "identical story content on the same shape with a different raw story ID must sign equal"
    );

    let (cmp_same, rt_same) = compare_and_roundtrip(&tmp, "group-same", base, &rev_same);
    for (label, doc) in [("same-mem", &cmp_same), ("same-rt", &rt_same)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.last_section.headers.default, None, "{label}: identical header reuses cover part");
        let kept_id = doc.sections()[0].1.headers.default.expect("cover header stays live for reuse");
        assert!(doc.parts.get(&kept_id).unwrap().blocks[0].as_para().unwrap().mark.del.is_none());
    }
    let acc_same = resolve_and_roundtrip(&tmp, "same-acc", rt_same, true);
    assert_eq!(
        grouped_header_story_texts(&acc_same, acc_same.last_section.headers.default.unwrap()),
        (Some("Banner".to_string()), None),
        "Accept All preserves left-shape story on reused header"
    );
}

/// #6276 CR5 finding 2 (thread 4794573129): when the deleted final section C explicitly shared
/// a header part `Header X` that another surviving section X still owns, and surviving section B
/// (inheriting `Header A` from section A) becomes the new final section, Compare must record
/// removal of C's obsolete final slot separately from deletion of the part: Accept All clears
/// `last_section.headers.default` so the final section inherits `Header A` while X retains
/// `Header X`; Reject All keeps both original references (`Header X` on X and C).
#[test]
fn deleted_final_section_with_shared_header_clears_obsolete_final_slot_on_accept() {
    let tmp = TempTestDir::new("wc-cmp-6276-shared-final-slot");

    let mut base = Document::new();
    let h_x = add_hf(&mut base, false, "Header X");
    let h_a = add_hf(&mut base, false, "Header A");
    base.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_x), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps::default()),
        text_para("Section C deleted body."),
    ];
    base.last_section.headers.default = Some(h_x);

    let mut rev = Document::new();
    let rh_x = add_hf(&mut rev, false, "Header X");
    let rh_a = add_hf(&mut rev, false, "Header A");
    rev.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_x), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];
    // Section B (revised last_section) inherits Header A (`headers.default == None`).

    let (compared, reopened) = compare_and_roundtrip(&tmp, "shared-final", base, &rev);
    for (label, doc) in [("cmp-mem", &compared), ("cmp-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // Header X is still owned by surviving section X, so it must stay live (not marked deleted).
        let x_hdr = doc.sections()[0].1.headers.default.expect("X keeps Header X");
        assert_part_live(doc, x_hdr, "Header X", label);
        // Header A is owned by surviving section A.
        let a_hdr = doc.sections()[1].1.headers.default.expect("A keeps Header A");
        assert_part_live(doc, a_hdr, "Header A", label);
        // Before resolution, C's reference is still present on last_section so Reject All restores it.
        let c_hdr = doc.last_section.headers.default.expect("last_section retains Header X until resolution");
        assert_part_live(doc, c_hdr, "Header X", label);
    }

    for (label, doc) in [("acc-mem", compared.clone()), ("acc-rt", reopened.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 3, "{label}: X, A, B survive");
        assert_part_live(&acc, acc.sections()[0].1.headers.default.expect("X retains Header X"), "Header X", label);
        assert_part_live(&acc, acc.sections()[1].1.headers.default.expect("A retains Header A"), "Header A", label);
        assert_eq!(acc.last_section.headers.default, None, "{label}: final section B must inherit Header A, not keep obsolete Header X");
        assert_eq!(stored_hf_ids(&acc).len(), 2, "{label}: Header X and Header A remain stored");
        assert!(crate::cmd::insert::compare_hf_state(&acc).is_none(), "{label}: marker cleaned up");
    }

    for (label, doc) in [("rej-mem", compared), ("rej-rt", reopened)] {
        let rej = resolve_and_roundtrip(&tmp, label, doc, false);
        assert_no_dangling_or_orphaned_hf(&rej, label);
        assert_eq!(rej.sections().len(), 4, "{label}: Reject All restores all 4 sections");
        assert_part_live(&rej, rej.sections()[0].1.headers.default.expect("X keeps Header X"), "Header X", label);
        assert_part_live(&rej, rej.sections()[1].1.headers.default.expect("A keeps Header A"), "Header A", label);
        assert_eq!(rej.sections()[2].1.headers.default, None, "{label}: B still inherits A");
        assert_part_live(&rej, rej.last_section.headers.default.expect("C keeps Header X"), "Header X", label);
        assert!(crate::cmd::insert::compare_hf_state(&rej).is_none(), "{label}: marker cleaned up");
    }

    // Subcase B: surviving final section B owns its own Header B (while C shared Header X with X);
    // Accept All must clear C's obsolete Header X reference so B's Header B absorbs cleanly rather
    // than being shadowed by Header X, while X retains Header X.
    let mut base_own = Document::new();
    let ox = add_hf(&mut base_own, false, "Header X");
    let ob = add_hf(&mut base_own, false, "Header B");
    base_own.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(ox), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(ob), ..Default::default() }, ..Default::default() }),
        text_para("Section C deleted body."),
    ];
    base_own.last_section.headers.default = Some(ox);

    let mut rev_own = Document::new();
    let rox = add_hf(&mut rev_own, false, "Header X");
    let rob = add_hf(&mut rev_own, false, "Header B");
    rev_own.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rox), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];
    rev_own.last_section.headers.default = Some(rob);

    let (cmp_own, rt_own) = compare_and_roundtrip(&tmp, "shared-final-own", base_own, &rev_own);
    for (label, doc) in [("own-acc-mem", cmp_own), ("own-acc-rt", rt_own.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 2, "{label}: X and B survive");
        assert_part_live(&acc, acc.sections()[0].1.headers.default.expect("X retains Header X"), "Header X", label);
        assert_part_live(&acc, acc.last_section.headers.default.expect("B retains Header B"), "Header B", label);
    }
    let rej_own = resolve_and_roundtrip(&tmp, "own-rej-rt", rt_own, false);
    assert_no_dangling_or_orphaned_hf(&rej_own, "own-rej-rt");
    assert_eq!(rej_own.sections().len(), 3);
    assert_part_live(&rej_own, rej_own.sections()[0].1.headers.default.unwrap(), "Header X", "own-rej-x");
    assert_part_live(&rej_own, rej_own.sections()[1].1.headers.default.unwrap(), "Header B", "own-rej-b");
    assert_part_live(&rej_own, rej_own.last_section.headers.default.unwrap(), "Header X", "own-rej-c");
}

/// #6276 CR5 finding 3 (thread 4794573123): the inherited-slot first-survivor check in
/// `mark_deleted_section_parts` must run in O(1) per survivor via precomputed survivor prefix
/// counts rather than rescanning the deleted prefix per survivor (which reaches ~150M flag checks
/// at 10k sections x 6 slots), while preserving exact first-survivor semantics.
#[test]
fn inherited_slot_first_survivor_check_avoids_quadratic_prefix_rescan_at_10k_sections() {
    const TOTAL_ORIG: usize = 10_000;
    const DELETED_PREFIX: usize = 5_000;
    const SURVIVORS: usize = TOTAL_ORIG - DELETED_PREFIX;

    let mut orig = Document::new();
    let h0 = add_hf(&mut orig, false, "H0");
    let h1 = add_hf(&mut orig, false, "H1");
    let h2 = add_hf(&mut orig, false, "H2");
    let f0 = add_hf(&mut orig, true, "F0");
    let f1 = add_hf(&mut orig, true, "F1");
    let f2 = add_hf(&mut orig, true, "F2");
    let all_six = SectionProps {
        headers: HeaderSet { default: Some(h0), first: Some(h1), even: Some(h2) },
        footers: HeaderSet { default: Some(f0), first: Some(f1), even: Some(f2) },
        ..Default::default()
    };

    orig.body = Vec::with_capacity(TOTAL_ORIG);
    orig.body.push(break_para(all_six));
    for _ in 1..TOTAL_ORIG - 1 {
        orig.body.push(break_para(SectionProps::default()));
    }
    orig.body.push(text_para("End"));

    // Revised keeps sections 5000..10000:
    // - rev 0 (matched to orig 5000, the FIRST survivor after deleted owner 0) makes all 6 slots
    //   explicit with matching content -> must reuse deleted owner 0's parts (0 gained slots).
    // - rev 1 (matched to orig 5001, a LATER survivor) makes default header explicit with matching
    //   content -> NOT first survivor after owner 0, so it must produce a GainedSlot.
    // - rev 2..SURVIVORS inherit all 6 slots.
    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "H0");
    let rh1 = add_hf(&mut rev, false, "H1");
    let rh2 = add_hf(&mut rev, false, "H2");
    let rf0 = add_hf(&mut rev, true, "F0");
    let rf1 = add_hf(&mut rev, true, "F1");
    let rf2 = add_hf(&mut rev, true, "F2");
    let rev_all_six = SectionProps {
        headers: HeaderSet { default: Some(rh0), first: Some(rh1), even: Some(rh2) },
        footers: HeaderSet { default: Some(rf0), first: Some(rf1), even: Some(rf2) },
        ..Default::default()
    };

    rev.body = Vec::with_capacity(SURVIVORS);
    rev.body.push(break_para(rev_all_six));
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..Default::default() }));
    for _ in 2..SURVIVORS - 1 {
        rev.body.push(break_para(SectionProps::default()));
    }
    rev.body.push(text_para("End"));

    let surviving: Vec<(usize, usize)> = (0..SURVIVORS).map(|v| (DELETED_PREFIX + v, v)).collect();
    let stats = compare::test_mark_deleted_section_parts_stats(&orig, &rev, &surviving, false);

    // Exact first-survivor semantics: rev 0 reuses owner 0's 6 parts (no gained slots); rev 1 is
    // not the first survivor after owner 0 so its explicit default header is a gained slot.
    assert_eq!(stats.gained_orig_rev_slot, vec![(Some(DELETED_PREFIX + 1), 1, 0)], "first-survivor semantics preserved");
    assert_eq!(stats.gained_count, 1);

    // Work must be linear in sections + inherited slot checks, not O(deleted_prefix * survivors).
    let linear_bound = TOTAL_ORIG + SURVIVORS * 6;
    assert!(
        stats.flag_checks <= linear_bound,
        "inherited-slot first-survivor check must be O(N), not quadratic: got {} checks (bound {})",
        stats.flag_checks,
        linear_bound
    );
}

/// #6276 CR6 finding (thread 4872740710): a changed-block positional paragraph pair whose word diff
/// retains no content (`Old` vs `New`) must not count as shared section body evidence. Comparing
/// `[Old (inline break, Old Header), Keep End]` against `[New, empty break (New Header), Keep End]`
/// must mark `Old Header` deleted and adopt `New Header` on the inserted break so Accept All keeps
/// `New Header` (never absorbing `Old Header` into the surviving break) and Reject All restores
/// `Old` + inline break + `Old Header`. When the paired paragraphs do retain shared content, the
/// moved break still matches and preserves its header.
#[test]
fn positional_paragraph_pair_without_retained_text_does_not_suppress_new_section_header() {
    let tmp = TempTestDir::new("wc-cmp-6276-positional-pair");

    let mut base = Document::new();
    let h_old = add_hf(&mut base, false, "Old Header");
    let h_end = add_hf(&mut base, false, "End Header");
    let mut p_old = Paragraph::with_text("Old", CharProps::default());
    p_old.section = Some(Box::new(SectionProps { headers: HeaderSet { default: Some(h_old), ..Default::default() }, ..Default::default() }));
    base.body = vec![Arc::new(Block::Para(p_old)), text_para("Keep End")];
    base.last_section.headers.default = Some(h_end);

    let mut rev = Document::new();
    let rh_new = add_hf(&mut rev, false, "New Header");
    let rh_end = add_hf(&mut rev, false, "End Header");
    rev.body = vec![
        text_para("New"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_new), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    rev.last_section.headers.default = Some(rh_end);

    let (compared, reopened) = compare_and_roundtrip(&tmp, "pos-pair", base.clone(), &rev);
    for (label, doc) in [("pos-mem", &compared), ("pos-rt", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let del_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.del.is_some())
            .expect("deleted original inline break present");
        assert_part_wholly_deleted(doc, del_brk.section.as_ref().unwrap().headers.default.expect("old header ref"), label);

        let ins_brk = doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .find(|p| p.section.is_some() && p.mark.ins.is_some() && p.mark.del.is_none())
            .expect("inserted replacement break present");
        assert_part_wholly_inserted(
            doc,
            ins_brk.section.as_ref().unwrap().headers.default.expect("inserted break adopts New Header"),
            "New Header",
            label,
        );
    }

    for (label, doc) in [("pos-acc-mem", compared.clone()), ("pos-acc-rt", reopened.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 2);
        assert_eq!(acc.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
        assert!(!stored_hf_ids(&acc).iter().any(|&id| live_part_text(&acc, id).contains("Old Header")), "{label}: Old Header removed");
        assert_part_live(&acc, acc.sections()[0].1.headers.default.unwrap(), "New Header", label);
        assert_part_live(&acc, acc.last_section.headers.default.unwrap(), "End Header", label);
    }

    for (label, doc) in [("pos-rej-mem", compared), ("pos-rej-rt", reopened)] {
        let rej = resolve_and_roundtrip(&tmp, label, doc, false);
        assert_no_dangling_or_orphaned_hf(&rej, label);
        assert_eq!(rej.sections().len(), 2);
        assert_eq!(rej.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
        assert!(rej.body[0].as_para().unwrap().section.is_some(), "{label}: inline break restored on Old");
        assert!(!stored_hf_ids(&rej).iter().any(|&id| live_part_text(&rej, id).contains("New Header")), "{label}: New Header removed");
        assert_part_live(&rej, rej.sections()[0].1.headers.default.unwrap(), "Old Header", label);
        assert_part_live(&rej, rej.last_section.headers.default.unwrap(), "End Header", label);
    }

    // Control: genuinely edited paragraph with retained text and moved break still matches and
    // keeps its shared header live through Accept All and Reject All.
    let mut base_shared = Document::new();
    let sh_old = add_hf(&mut base_shared, false, "Shared Header");
    let sh_end = add_hf(&mut base_shared, false, "End Header");
    let mut p_shared = Paragraph::with_text("Shared intro old", CharProps::default());
    p_shared.section = Some(Box::new(SectionProps { headers: HeaderSet { default: Some(sh_old), ..Default::default() }, ..Default::default() }));
    base_shared.body = vec![Arc::new(Block::Para(p_shared)), text_para("Keep End")];
    base_shared.last_section.headers.default = Some(sh_end);

    let mut rev_shared = Document::new();
    let rsh_same = add_hf(&mut rev_shared, false, "Shared Header");
    let rsh_end = add_hf(&mut rev_shared, false, "End Header");
    rev_shared.body = vec![
        text_para("Shared intro new"),
        break_para(SectionProps { headers: HeaderSet { default: Some(rsh_same), ..Default::default() }, ..Default::default() }),
        text_para("Keep End"),
    ];
    rev_shared.last_section.headers.default = Some(rsh_end);

    let (_, rt_shared) = compare_and_roundtrip(&tmp, "pos-shared", base_shared, &rev_shared);
    assert_no_dangling_or_orphaned_hf(&rt_shared, "pos-shared-rt");
    let acc_shared = resolve_and_roundtrip(&tmp, "pos-shared-acc", rt_shared.clone(), true);
    assert_no_dangling_or_orphaned_hf(&acc_shared, "pos-shared-acc");
    assert_part_live(&acc_shared, acc_shared.sections()[0].1.headers.default.unwrap(), "Shared Header", "pos-shared-acc");
    let rej_shared = resolve_and_roundtrip(&tmp, "pos-shared-rej", rt_shared, false);
    assert_no_dangling_or_orphaned_hf(&rej_shared, "pos-shared-rej");
    assert_part_live(&rej_shared, rej_shared.sections()[0].1.headers.default.unwrap(), "Shared Header", "pos-shared-rej");
}

/// #6276 CR6 finding (thread 4872740725): header signatures with identical text and distinct direct
/// RGB run colors (or other frequently varying character formatting) must hash into separate
/// buckets instead of colliding into a quadratic probe scan, while identical formatted headers
/// still deduplicate to the same interned signature ID.
#[test]
fn header_signature_bucket_key_separates_run_colors_without_quadratic_probes() {
    use wordcraft_doc::props::{Highlight, Rgb, TextColor, Underline};

    const COUNT: usize = 2_000;
    let mut orig = Document::new();
    orig.body.clear();

    for i in 0..COUNT {
        let color = TextColor::Rgb(Rgb(((i >> 8) & 0xFF) as u8, (i & 0xFF) as u8, ((i * 7) & 0xFF) as u8));
        let mut p = Paragraph::with_text("Shared prefix ", CharProps::default());
        p.insert_text(p.len(), "tail", &CharProps { color: Some(color), ..Default::default() }).unwrap();
        let hid = orig.add_part(PartKind::Header, vec![Arc::new(Block::Para(p))]);
        orig.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(hid), ..Default::default() }, ..Default::default() }));
    }
    // Also add duplicate formatted headers and formatting-only variants (underline/highlight/shading).
    let mut rev = Document::new();
    rev.body.clear();
    let sample_color = TextColor::Rgb(Rgb(0, 42, ((42 * 7) & 0xFF) as u8));
    let mut dup = Paragraph::with_text("Shared prefix ", CharProps::default());
    dup.insert_text(dup.len(), "tail", &CharProps { color: Some(sample_color), ..Default::default() }).unwrap();
    let rev_dup = rev.add_part(PartKind::Header, vec![Arc::new(Block::Para(dup))]);
    let rev_under = rev.add_part(
        PartKind::Header,
        vec![Arc::new(Block::Para(Paragraph::with_text("Variant", CharProps { underline: Some(Underline::Single), ..Default::default() })))],
    );
    let rev_hi = rev.add_part(
        PartKind::Header,
        vec![Arc::new(Block::Para(Paragraph::with_text("Variant", CharProps { highlight: Some(Highlight::Yellow), ..Default::default() })))],
    );
    let rev_sh = rev.add_part(
        PartKind::Header,
        vec![Arc::new(Block::Para(Paragraph::with_text("Variant", CharProps { shading: Some(Rgb(10, 20, 30)), ..Default::default() })))],
    );
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rev_dup), ..Default::default() }, ..Default::default() }));
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rev_under), ..Default::default() }, ..Default::default() }));
    rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(rev_hi), ..Default::default() }, ..Default::default() }));
    rev.last_section.headers.default = Some(rev_sh);

    let stats = super::super::compare::test_section_sig_stats(&orig, &rev, false);
    assert_eq!(stats.unique_sigs, COUNT + 3, "2,000 color variants + 3 formatting variants; duplicate color deduplicates");
    assert_eq!(stats.orig_eff_sigs[42][0], stats.rev_eff_sigs[0][0], "matching colored header reuses the exact same interned ID");
    assert_ne!(stats.rev_eff_sigs[1][0], stats.rev_eff_sigs[2][0], "underline vs highlight distinct");
    assert_ne!(stats.rev_eff_sigs[2][0], stats.rev_eff_sigs[3][0], "highlight vs shading distinct");
    assert!(
        stats.sig_eq_probes < 100,
        "2,000 distinct RGB-colored headers must avoid bucket collision scans (got {} probes; unfixed would be ~1,999,000)",
        stats.sig_eq_probes
    );
}

/// #6276 CR6 finding (thread 4872740662): rejecting a Compare-inserted empty section separator
/// immediately before a table (`[A, table, Tail]` vs `[A (inline break), table, Tail]`) must
/// remove the empty separator and remap selections inside/after the table, while a paragraph
/// separating two tables must still be preserved.
#[test]
fn rejected_section_separator_before_table_is_removed_and_selection_remaps() {
    use wordcraft_doc::{Path, Pos, Revision, RevisionKind, table::Table};

    let tmp = TempTestDir::new("wc-cmp-6276-sep-before-table");

    let make_table = |cell_text: &str| -> Arc<Block> {
        let mut t = Table::new(1, 1, 200.0);
        t.rows[0].cells[0].blocks = vec![text_para(cell_text)];
        Arc::new(Block::Table(t))
    };

    let mut base = Document::new();
    base.body = vec![text_para("Alpha"), make_table("Cell text"), text_para("Tail")];

    let mut rev = Document::new();
    let mut p_a = Paragraph::with_text("Alpha", CharProps::default());
    p_a.section = Some(Box::new(SectionProps::default()));
    rev.body = vec![Arc::new(Block::Para(p_a)), make_table("Cell text"), text_para("Tail")];

    let (compared, reopened) = compare_and_roundtrip(&tmp, "sep-tbl", base.clone(), &rev);
    // Compare inserts an empty tracked separator paragraph at index 1 before the table at index 2.
    assert_eq!(compared.body.len(), 4);
    assert!(compared.body[1].as_para().is_some_and(|p| p.is_empty() && p.section.is_some() && p.mark.ins.is_some()));
    assert!(compared.body[2].as_table().is_some());

    // Accept All: joins separator into Alpha, yielding [Alpha (with break), table, Tail].
    for (label, doc) in [("acc-mem", compared.clone()), ("acc-rt", reopened.clone())] {
        let acc = resolve_and_roundtrip(&tmp, label, doc, true);
        assert_eq!(acc.body.len(), 3, "{label}: exact 3 blocks after Accept All");
        assert!(acc.body[0].as_para().is_some_and(|p| p.plain_text() == "Alpha" && p.section.is_some()), "{label}: Alpha carries break");
        assert!(acc.body[1].as_table().is_some(), "{label}: table at index 1");
        assert_eq!(acc.body[2].as_para().unwrap().plain_text(), "Tail", "{label}: Tail at index 2");
    }

    // Reject All: removes the empty separator before the table AND remaps selection cleanly.
    for (label, doc) in [("rej-mem", compared.clone()), ("rej-rt", reopened.clone())] {
        let rej = resolve_and_roundtrip(&tmp, label, doc, false);
        assert_eq!(rej.body.len(), 3, "{label}: no extra blank paragraph before table after Reject All");
        assert!(rej.body[0].as_para().is_some_and(|p| p.plain_text() == "Alpha" && p.section.is_none()), "{label}: Alpha without break");
        assert!(rej.body[1].as_table().is_some(), "{label}: table shifted back to index 1");
        assert_eq!(rej.body[2].as_para().unwrap().plain_text(), "Tail", "{label}: Tail shifted back to index 2");
    }

    // Verify selection remapping across all three positions during Reject All.
    // 1) Caret inside the removed separator [1] moves to end of Alpha [0].
    let mut s_sep = Session::new(compared.clone());
    s_sep.sel = crate::Selection::caret(Pos::body(1, 0));
    s_sep.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_sep.sel.focus, Pos::body(0, "Alpha".len()), "caret in removed separator moves to end of preceding para");

    // 2) Caret inside the following table cell [2, 0, 0, 0] off 4 shifts to [1, 0, 0, 0] off 4.
    let mut s_cell = Session::new(compared.clone());
    s_cell.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 4 });
    s_cell.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(
        s_cell.sel.focus,
        Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 4 },
        "caret in following table cell shifts one block back"
    );

    // 3) Caret inside Tail [3] off 2 shifts to [2] off 2.
    let mut s_tail = Session::new(compared);
    s_tail.sel = crate::Selection::caret(Pos::body(3, 2));
    s_tail.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_tail.sel.focus, Pos::body(2, 2), "caret in following Tail shifts one block back");

    // Guard: an empty inserted paragraph separating TWO tables must NOT be removed on Reject All.
    let mut two_tbl = Document::new();
    two_tbl.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-12-01T00:00:00Z"));
    let mut between = Paragraph::new();
    between.mark.ins = Some(0);
    two_tbl.body = vec![make_table("T1"), Arc::new(Block::Para(between)), make_table("T2"), text_para("End")];
    let mut s_two = Session::new(two_tbl);
    s_two.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_two.doc.body.len(), 4, "paragraph separating two tables must remain");
    assert!(s_two.doc.body[0].as_table().is_some());
    assert!(s_two.doc.body[1].as_para().is_some_and(|p| p.is_empty() && p.mark.ins.is_none()));
    assert!(s_two.doc.body[2].as_table().is_some());
}

/// #6276 CR6 finding (thread 4872740680): Reject All must strip a header/footer slot only when
/// Compare explicitly recorded creating that slot. A native document whose surviving section has
/// an existing explicit header with wholly-inserted content by Alice (empty date) and an unrelated
/// section-break deletion by Alice (empty date) must resolve the header insertions in place,
/// preserving the explicit empty header instead of stripping the slot and inheriting the preceding
/// section's header.
#[test]
fn native_wholly_inserted_header_on_surviving_section_resolves_in_place_on_reject() {
    use wordcraft_doc::{Revision, RevisionKind};

    let tmp = TempTestDir::new("wc-cmp-6276-native-ins-hdr");

    let mut doc = Document::new();
    // Both revisions share author "Alice" and empty date "", matching the exact collision pattern.
    doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", ""));
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", ""));

    let h0 = add_hf(&mut doc, false, "Preceding Section Header");
    let mut h1_para = Paragraph::with_text("Alice Draft", CharProps { ins: Some(0), ..Default::default() });
    h1_para.mark.ins = Some(0);
    let h1 = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(h1_para))]);

    let mut del_brk = Paragraph::new();
    del_brk.section = Some(Box::new(SectionProps::default()));
    del_brk.mark.del = Some(1);

    doc.body = vec![
        text_para("Section 0 body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..Default::default() }),
        text_para("Section 1 body (surviving explicit header with tracked insertion)."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..Default::default() }),
        text_para("Section 2 body."),
        Arc::new(Block::Para(del_brk)),
        text_para("Section 3 body."),
    ];

    let saved = tmp.path("native-ins.docx");
    crate::io::save_path(&saved, &doc).unwrap();
    let reopened = crate::io::open_path(&saved).unwrap();

    for (label, input) in [("native-mem", doc), ("native-rt", reopened)] {
        let rej = resolve_and_roundtrip(&tmp, label, input, false);
        assert_no_dangling_or_orphaned_hf(&rej, label);
        assert_eq!(rej.sections().len(), 4, "{label}: all 4 sections remain on Reject All");
        let s0_hdr = rej.sections()[0].1.headers.default.expect("section 0 keeps Preceding Section Header");
        assert_part_live(&rej, s0_hdr, "Preceding Section Header", label);
        let s1_hdr = rej.sections()[1].1.headers.default.expect("section 1 MUST keep its explicit header slot (never stripped to inherit section 0)");
        assert_ne!(s1_hdr, s0_hdr, "{label}: section 1 keeps its own distinct header part");
        assert_part_live(&rej, s1_hdr, "", label);
    }
}

/// #6276 CR6 finding (thread 4872740696): when Compare marks a final header slot for removal,
/// editing or replacing that final header after Compare (via `insert.header` or direct story edit)
/// must invalidate the removal record so Accept All preserves the user's new live header instead
/// of clearing/deleting it. Unchanged obsolete final slots (including shared ones) still clear.
#[test]
fn post_compare_edit_of_final_header_preserves_live_header_on_accept() {
    use wordcraft_doc::Pos;

    let tmp = TempTestDir::new("wc-cmp-6276-post-cmp-edit");

    // Fixture A: `[A (A Header), B (inherits), C (Old Final)]` -> `[A (A Header), B (inherits)]`.
    let mut base = Document::new();
    let h_a = add_hf(&mut base, false, "A Header");
    let h_c = add_hf(&mut base, false, "Old Final Header");
    base.body = vec![
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps::default()),
        text_para("Section C body."),
    ];
    base.last_section.headers.default = Some(h_c);

    let mut rev = Document::new();
    let rh_a = add_hf(&mut rev, false, "A Header");
    rev.body = vec![
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];

    let (compared, reopened) = compare_and_roundtrip(&tmp, "edit-final", base, &rev);

    // Case 1: User calls `insert.header` on the final section (reusing the part ID with unmarked text).
    for (label, doc) in [("insert-hdr-mem", compared.clone()), ("insert-hdr-rt", reopened.clone())] {
        let mut s = Session::new(doc);
        let last_block = s.doc.body.len() - 1;
        s.sel = crate::Selection::caret(Pos::body(last_block, 0));
        s.run("insert.header", &json!({"text": "User Replacement Header"})).unwrap();
        let after_edit_path = tmp.path(&format!("{label}-edited.docx"));
        crate::io::save_path(&after_edit_path, &s.doc).unwrap();
        let edited_rt = crate::io::open_path(&after_edit_path).unwrap();

        let acc = resolve_and_roundtrip(&tmp, label, edited_rt, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 2, "{label}: 2 surviving sections");
        let final_hdr = acc.last_section.headers.default.expect("edited final header must survive Accept All");
        assert_part_live(&acc, final_hdr, "User Replacement Header", label);
        assert_part_live(&acc, acc.sections()[0].1.headers.default.unwrap(), "A Header", label);
    }

    // Case 2: Direct edit to the final header story (without `insert.header`), exercising
    // fingerprint validation even across DOCX round-trip.
    {
        let mut edited = reopened.clone();
        let final_id = edited.last_section.headers.default.expect("final header exists");
        edited.set_story(StoryRef::Part(final_id), vec![text_para("Direct Typed Final")]).unwrap();
        let p = tmp.path("direct-edit.docx");
        crate::io::save_path(&p, &edited).unwrap();
        let edited_rt = crate::io::open_path(&p).unwrap();

        let acc = resolve_and_roundtrip(&tmp, "direct-edit-acc", edited_rt, true);
        assert_no_dangling_or_orphaned_hf(&acc, "direct-edit-acc");
        let final_hdr = acc.last_section.headers.default.expect("directly edited final header must survive Accept All");
        assert_part_live(&acc, final_hdr, "Direct Typed Final", "direct-edit-acc");
    }

    // Case 3: Compare also staged a gained final replacement on a trailing deleted break, then
    // user replaces the final header via `insert.header`: Accept All must keep User Final and leave
    // zero orphaned parts.
    let mut base_staged = Document::new();
    let old_fin = add_hf(&mut base_staged, false, "Old Final");
    base_staged.body = vec![text_para("Keep body."), break_para(SectionProps::default()), text_para("Deleted tail.")];
    base_staged.last_section.headers.default = Some(old_fin);

    let mut rev_staged = Document::new();
    let new_fin = add_hf(&mut rev_staged, false, "New Staged Final");
    rev_staged.body = vec![text_para("Keep body.")];
    rev_staged.last_section.headers.default = Some(new_fin);

    let (_, staged_rt) = compare_and_roundtrip(&tmp, "staged-edit", base_staged, &rev_staged);
    let mut s_staged = Session::new(staged_rt);
    let last_blk = s_staged.doc.body.len() - 1;
    s_staged.sel = crate::Selection::caret(Pos::body(last_blk, 0));
    s_staged.run("insert.header", &json!({"text": "User Override Final"})).unwrap();
    let acc_staged = resolve_and_roundtrip(&tmp, "staged-edit-acc", s_staged.doc, true);
    assert_no_dangling_or_orphaned_hf(&acc_staged, "staged-edit-acc");
    assert_eq!(acc_staged.sections().len(), 1);
    let kept_id = acc_staged.last_section.headers.default.expect("user override final header survives");
    assert_part_live(&acc_staged, kept_id, "User Override Final", "staged-edit-acc");
    assert_eq!(stored_hf_ids(&acc_staged).len(), 1, "obsolete Compare-staged part cleaned up with zero orphans");
}

/// #6276 CR6 finding (thread 4872740734): comparing a pending Compare DOCX against an exact copy
/// (e.g. with `formatting: false` or `true`) must preserve pending final-slot removal evidence when
/// the corresponding trailing deleted break and final slot are unchanged, and must invalidate that
/// evidence when either target changes.
#[test]
fn noop_compare_preserves_pending_final_slot_evidence_and_invalidates_when_targets_change() {
    let tmp = TempTestDir::new("wc-cmp-6276-noop-final-slot");

    // Shared-final-header fixture: `[X (Header X), A (Header A), B (inherits A), C (Header X)]`
    // -> `[X (Header X), A (Header A), B (inherits A)]`.
    let mut base = Document::new();
    let h_x = add_hf(&mut base, false, "Header X");
    let h_a = add_hf(&mut base, false, "Header A");
    base.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_x), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps::default()),
        text_para("Section C deleted body."),
    ];
    base.last_section.headers.default = Some(h_x);

    let mut rev = Document::new();
    let rh_x = add_hf(&mut rev, false, "Header X");
    let rh_a = add_hf(&mut rev, false, "Header A");
    rev.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_x), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];

    let (_, pending) = compare_and_roundtrip(&tmp, "noop-base", base, &rev);
    let pending_copy_path = tmp.path("pending-copy.docx");
    crate::io::save_path(&pending_copy_path, &pending).unwrap();

    // Case 1: No-op Compare against an exact copy with both `formatting: false` and `formatting: true`.
    for formatting in [false, true] {
        let label = if formatting { "noop-fmt-true" } else { "noop-fmt-false" };
        let mut s = Session::new(pending.clone());
        s.run(
            "review.compare",
            &json!({
                "path": pending_copy_path.to_string_lossy(),
                "caseChanges": true,
                "whiteSpace": true,
                "formatting": formatting,
                "level": "word",
                "showIn": "new",
            }),
        )
        .unwrap();
        let cmp2_path = tmp.path(&format!("{label}-cmp2.docx"));
        crate::io::save_path(&cmp2_path, &s.doc).unwrap();
        let cmp2_rt = crate::io::open_path(&cmp2_path).unwrap();

        assert!(
            crate::cmd::insert::compare_hf_state(&cmp2_rt).is_some_and(|st| st.removed.iter().any(|r| r.sec.is_none())),
            "{label}: pending final-slot removal evidence preserved across no-op Compare"
        );

        let acc = resolve_and_roundtrip(&tmp, label, cmp2_rt, true);
        assert_no_dangling_or_orphaned_hf(&acc, label);
        assert_eq!(acc.sections().len(), 3, "{label}: X, A, B survive");
        assert_part_live(&acc, acc.sections()[0].1.headers.default.expect("X keeps Header X"), "Header X", label);
        assert_part_live(&acc, acc.sections()[1].1.headers.default.expect("A keeps Header A"), "Header A", label);
        assert_eq!(acc.last_section.headers.default, None, "{label}: obsolete Header X reference cleared on final section B");
        assert!(crate::cmd::insert::compare_hf_state(&acc).is_none(), "{label}: marker cleaned up after Accept All");
    }

    // Case 2: Invalidate when the target trailing deleted break changes (becomes a live break).
    let mut live_break_rev = pending.clone();
    for blk in &mut live_break_rev.body {
        if let Block::Para(p) = Arc::make_mut(blk)
            && p.section.is_some()
            && p.mark.del.is_some()
        {
            p.mark.del = None;
            p.touch();
        }
    }
    let live_rev_path = tmp.path("live-break-rev.docx");
    crate::io::save_path(&live_rev_path, &live_break_rev).unwrap();
    let mut s_inv_brk = Session::new(pending.clone());
    s_inv_brk
        .run(
            "review.compare",
            &json!({
                "path": live_rev_path.to_string_lossy(),
                "caseChanges": true,
                "whiteSpace": true,
                "formatting": false,
                "level": "word",
                "showIn": "new",
            }),
        )
        .unwrap();
    assert!(
        crate::cmd::insert::compare_hf_state(&s_inv_brk.doc).is_none(),
        "invalidates pending final-slot evidence when the trailing break is no longer deleted"
    );

    // Case 3: Invalidate when the target final slot changes before a no-op Compare.
    let mut edited_pending = pending;
    let new_final_id = add_hf(&mut edited_pending, false, "Edited Before Noop");
    edited_pending.last_section.headers.default = Some(new_final_id);
    let edited_copy_path = tmp.path("edited-pending-copy.docx");
    crate::io::save_path(&edited_copy_path, &edited_pending).unwrap();
    let mut s_inv_slot = Session::new(edited_pending);
    s_inv_slot
        .run(
            "review.compare",
            &json!({
                "path": edited_copy_path.to_string_lossy(),
                "caseChanges": true,
                "whiteSpace": true,
                "formatting": false,
                "level": "word",
                "showIn": "new",
            }),
        )
        .unwrap();
    assert!(
        crate::cmd::insert::compare_hf_state(&s_inv_slot.doc).is_none(),
        "invalidates pending final-slot evidence when the final slot content changed"
    );
    let acc_edited = resolve_and_roundtrip(&tmp, "inv-slot-acc", s_inv_slot.doc, true);
    assert_no_dangling_or_orphaned_hf(&acc_edited, "inv-slot-acc");
    assert_part_live(
        &acc_edited,
        acc_edited.last_section.headers.default.expect("edited final header survives"),
        "Edited Before Noop",
        "inv-slot-acc",
    );
}

/// Regression test for single-pass ordinal remapping in `reconcile_deleted_sections`: when a
/// second Compare both inserts a section break before a previously Compare-inserted header slot
/// (shifting its break ordinal from `old_ord` to `out_ord`) and deletes a later break (taking the
/// non-fast path), `prune_compare_hf_state` must remap prior `InsertedHfSlot` ordinals once rather
/// than double-remapping and dropping the evidence.
#[test]
fn chained_compare_preserves_prior_inserted_slot_ordinals_without_double_remap() {
    let tmp = TempTestDir::new("wc-cmp-6276-chained-remap");

    // Compare #1: `[S0 (H0), S1 (inherits), S2 (H2), S3 (H3)]` -> `[S0 (H0), S1 (Gained H1), S3 (H3)]`.
    let mut base1 = Document::new();
    let h0 = add_hf(&mut base1, false, "Header 0");
    let h2 = add_hf(&mut base1, false, "Header 2");
    let h3 = add_hf(&mut base1, false, "Header 3");
    base1.body = vec![
        text_para("Section 0 body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..Default::default() }),
        text_para("Section 1 body."),
        break_para(SectionProps::default()),
        text_para("Section 2 deleted body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h2), ..Default::default() }, ..Default::default() }),
        text_para("Section 3 tail."),
    ];
    base1.last_section.headers.default = Some(h3);

    let mut rev1 = Document::new();
    let rh0 = add_hf(&mut rev1, false, "Header 0");
    let rh1 = add_hf(&mut rev1, false, "Gained H1");
    let rh3 = add_hf(&mut rev1, false, "Header 3");
    rev1.body = vec![
        text_para("Section 0 body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..Default::default() }),
        text_para("Section 1 body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh1), ..Default::default() }, ..Default::default() }),
        text_para("Section 3 tail."),
    ];
    rev1.last_section.headers.default = Some(rh3);

    let (_, pending1) = compare_and_roundtrip(&tmp, "chain-cmp1", base1, &rev1);
    let st1 = crate::cmd::insert::compare_hf_state(&pending1).expect("Compare #1 records gained slot on S1");
    assert!(st1.inserted.iter().any(|e| e.sec == Some(1) && e.slot == 0), "Compare #1 recorded S1 at old_ord=1: {st1:?}");

    // Compare #2: prepend a new section break before S0 (shifting S1 from old_ord=1 to out_ord=2)
    // and drop S2's deleted break so Compare #2 deletes a break and enters the full reconciliation path.
    let mut rev2 = pending1.clone();
    rev2.body.retain(|b| !b.as_para().is_some_and(|p| p.section.is_some() && p.mark.del.is_some()));
    rev2.body.insert(0, break_para(SectionProps::default()));
    rev2.body.insert(0, text_para("Prepended section."));
    let rev2_path = tmp.path("chain-rev2.docx");
    crate::io::save_path(&rev2_path, &rev2).unwrap();

    let mut s2 = Session::new(pending1);
    s2.run(
        "review.compare",
        &json!({
            "path": rev2_path.to_string_lossy(),
            "caseChanges": true,
            "whiteSpace": true,
            "formatting": true,
            "level": "word",
            "showIn": "new",
        }),
    )
    .unwrap();
    let cmp2_path = tmp.path("chain-cmp2.docx");
    crate::io::save_path(&cmp2_path, &s2.doc).unwrap();
    let cmp2_rt = crate::io::open_path(&cmp2_path).unwrap();

    let st2 = crate::cmd::insert::compare_hf_state(&cmp2_rt).expect("Compare #2 preserves shifted S1 inserted slot");
    assert!(st2.inserted.iter().any(|e| e.sec == Some(2) && e.slot == 0), "S1 shifted once from old_ord=1 to out_ord=2: {st2:?}");

    let rej = resolve_and_roundtrip(&tmp, "chain-rej", cmp2_rt, false);
    assert_no_dangling_or_orphaned_hf(&rej, "chain-rej");
    assert_eq!(rej.sections().len(), 4, "Reject All restores the 4 original sections");
    assert_part_live(&rej, rej.sections()[0].1.headers.default.unwrap(), "Header 0", "chain-rej");
    assert_eq!(rej.sections()[1].1.headers.default, None, "Reject All strips Compare #1's gained H1 from S1");
    assert_part_live(&rej, rej.sections()[2].1.headers.default.unwrap(), "Header 2", "chain-rej");
    assert_part_live(&rej, rej.last_section.headers.default.unwrap(), "Header 3", "chain-rej");
}

/// #6276 Astra finding 1: an ordinary section split (`layout.break`) after Compare shifts break
/// ordinals; Reject All must still identify and strip every Compare-inserted header/footer slot
/// (restoring inheritance instead of fabricating explicit empty stories), Accept All must still
/// install a shifted Compare-staged gained final slot, and a coincidental native wholly-inserted
/// twin with identical author/date/text must remain protected.
#[test]
fn reject_all_after_section_split_restores_inherited_variants_without_fabricating_empty_stories() {
    use wordcraft_doc::{Pos, RevisionKind};

    let tmp = TempTestDir::new("wc-cmp-6276-split-reject");

    let add_six_set = |doc: &mut Document, tag: &str| -> SectionProps {
        let hd = add_hf(doc, false, &format!("{tag} Default H"));
        let hf = add_hf(doc, false, &format!("{tag} First H"));
        let he = add_hf(doc, false, &format!("{tag} Even H"));
        let fd = add_hf(doc, true, &format!("{tag} Default F"));
        let ff = add_hf(doc, true, &format!("{tag} First F"));
        let fe = add_hf(doc, true, &format!("{tag} Even F"));
        SectionProps {
            title_page: true,
            headers: HeaderSet { default: Some(hd), first: Some(hf), even: Some(he) },
            footers: HeaderSet { default: Some(fd), first: Some(ff), even: Some(fe) },
            ..Default::default()
        }
    };

    let sec_six_texts = |doc: &Document, sec: &SectionProps| -> [Option<String>; 6] {
        [sec.headers.default, sec.headers.first, sec.headers.even, sec.footers.default, sec.footers.first, sec.footers.even]
            .map(|opt| opt.map(|id| live_part_text(doc, id)))
    };

    // Case 1 (exact Astra reproducer): Start(A), Keep(inherit A), Drop(D), End(E) ->
    // Start(A), Keep(K), End(E); save/reopen; layout.break continuous at block 0 off 2; rejectAll.
    let mut base = Document::new();
    base.settings.even_odd_headers = true;
    let sec_a = add_six_set(&mut base, "SetA");
    let sec_d = add_six_set(&mut base, "SetD");
    let sec_e = add_six_set(&mut base, "SetE");
    base.body = vec![
        text_para("Start body paragraph."),
        break_para(sec_a),
        text_para("Keep body paragraph."),
        break_para(SectionProps { title_page: true, ..Default::default() }),
        text_para("Drop body paragraph."),
        break_para(sec_d),
        text_para("End body paragraph."),
    ];
    base.last_section = sec_e;

    let mut rev = Document::new();
    rev.settings.even_odd_headers = true;
    let rev_a = add_six_set(&mut rev, "SetA");
    let rev_k = add_six_set(&mut rev, "SetK");
    let rev_e = add_six_set(&mut rev, "SetE");
    rev.body = vec![
        text_para("Start body paragraph."),
        break_para(rev_a),
        text_para("Keep body paragraph."),
        break_para(rev_k),
        text_para("End body paragraph."),
    ];
    rev.last_section = rev_e;

    let (_, pending) = compare_and_roundtrip(&tmp, "split-repro", base, &rev);

    let mut s = Session::new(pending.clone());
    s.sel = crate::Selection::caret(Pos::body(0, 2));
    s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    s.run("review.rejectAll", &json!({})).unwrap();
    let rej_path = tmp.path("split-repro-rej.docx");
    crate::io::save_path(&rej_path, &s.doc).unwrap();
    let rej = crate::io::open_path(&rej_path).unwrap();

    assert_no_dangling_or_orphaned_hf(&rej, "split-repro-rej");
    let secs = rej.sections();
    assert_eq!(secs.len(), 5, "extra untracked split remains: Start1, Start2, Keep, Drop, End");
    let expected_a = [
        Some("SetA Default H".to_string()),
        Some("SetA First H".to_string()),
        Some("SetA Even H".to_string()),
        Some("SetA Default F".to_string()),
        Some("SetA First F".to_string()),
        Some("SetA Even F".to_string()),
    ];
    let expected_d = [
        Some("SetD Default H".to_string()),
        Some("SetD First H".to_string()),
        Some("SetD Even H".to_string()),
        Some("SetD Default F".to_string()),
        Some("SetD First F".to_string()),
        Some("SetD Even F".to_string()),
    ];
    let expected_e = [
        Some("SetE Default H".to_string()),
        Some("SetE First H".to_string()),
        Some("SetE Even H".to_string()),
        Some("SetE Default F".to_string()),
        Some("SetE First F".to_string()),
        Some("SetE Even F".to_string()),
    ];
    assert_eq!(sec_six_texts(&rej, secs[0].1), expected_a, "Start1 keeps SetA");
    assert_eq!(sec_six_texts(&rej, secs[1].1), expected_a, "Start2 keeps SetA");
    assert_eq!(sec_six_texts(&rej, secs[2].1), [None, None, None, None, None, None], "Keep inherits SetA (zero fabricated empty stories)");
    assert_eq!(sec_six_texts(&rej, secs[3].1), expected_d, "Drop restores SetD");
    assert_eq!(sec_six_texts(&rej, secs[4].1), expected_e, "End keeps SetE");

    // Case 2: Splitting a section before a Compare-staged gained final header still installs it on Accept All.
    let mut base_staged = Document::new();
    let h_old_fin = add_hf(&mut base_staged, false, "Old Final H");
    base_staged.body = vec![text_para("Keep body."), break_para(SectionProps::default()), text_para("Drop tail.")];
    base_staged.last_section.headers.default = Some(h_old_fin);

    let mut rev_staged = Document::new();
    let h_new_fin = add_hf(&mut rev_staged, false, "New Staged Final H");
    rev_staged.body = vec![text_para("Keep body.")];
    rev_staged.last_section.headers.default = Some(h_new_fin);

    let (_, staged_pending) = compare_and_roundtrip(&tmp, "split-staged", base_staged, &rev_staged);
    let mut s_staged = Session::new(staged_pending);
    s_staged.sel = crate::Selection::caret(Pos::body(0, 2));
    s_staged.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    s_staged.run("review.acceptAll", &json!({})).unwrap();
    let acc_path = tmp.path("split-staged-acc.docx");
    crate::io::save_path(&acc_path, &s_staged.doc).unwrap();
    let acc = crate::io::open_path(&acc_path).unwrap();
    assert_no_dangling_or_orphaned_hf(&acc, "split-staged-acc");
    assert_eq!(acc.sections().len(), 2, "untracked split survives plus final section");
    assert_part_live(
        &acc,
        acc.last_section.headers.default.expect("staged final header installed despite shifted ordinal"),
        "New Staged Final H",
        "split-staged-acc",
    );

    // Case 3: Coincidental native wholly-inserted twin with the EXACT SAME author, second, and
    // text stays protected even when a Compare-inserted header exists elsewhere and a section
    // split shifts ordinals. Pin the test clock so the native date and Compare's clock collide.
    struct PinNowGuard;
    impl Drop for PinNowGuard {
        fn drop(&mut self) {
            crate::cmd::TEST_NOW.with(|c| c.set(None));
        }
    }
    crate::cmd::TEST_NOW.with(|c| c.set(Some(1_765_000_000)));
    let _pin_now = PinNowGuard;
    let native_rev = crate::cmd::made_revision(RevisionKind::Insert, "Compare".into(), crate::cmd::now_iso());
    let pinned_date = native_rev.date.clone();

    let mut twin_base = Document::new();
    twin_base.revisions.push(native_rev);
    let mut native_p = Paragraph::with_text("Twin Header", CharProps { ins: Some(0), ..Default::default() });
    native_p.mark.ins = Some(0);
    let h_native = twin_base.add_part(PartKind::Header, vec![Arc::new(Block::Para(native_p))]);
    let h_drop = add_hf(&mut twin_base, false, "Drop H");
    let h_end = add_hf(&mut twin_base, false, "End H");
    twin_base.body = vec![
        text_para("Native Twin Section."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_native), ..Default::default() }, ..Default::default() }),
        text_para("Compare Gain Section."),
        break_para(SectionProps::default()),
        text_para("Drop Section."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_drop), ..Default::default() }, ..Default::default() }),
        text_para("End Section."),
    ];
    twin_base.last_section.headers.default = Some(h_end);

    let mut twin_rev = Document::new();
    let r_twin = add_hf(&mut twin_rev, false, "Twin Header");
    let r_gain = add_hf(&mut twin_rev, false, "Twin Header");
    let r_end = add_hf(&mut twin_rev, false, "End H");
    twin_rev.body = vec![
        text_para("Native Twin Section."),
        break_para(SectionProps { headers: HeaderSet { default: Some(r_twin), ..Default::default() }, ..Default::default() }),
        text_para("Compare Gain Section."),
        break_para(SectionProps { headers: HeaderSet { default: Some(r_gain), ..Default::default() }, ..Default::default() }),
        text_para("End Section."),
    ];
    twin_rev.last_section.headers.default = Some(r_end);

    let mut s_twin = Session::new(twin_base);
    let twin_rev_path = tmp.path("twin-rev.docx");
    crate::io::save_path(&twin_rev_path, &twin_rev).unwrap();
    s_twin.run("review.compare", &json!({"path": twin_rev_path.to_string_lossy(), "author": "Compare", "showIn": "new"})).unwrap();
    let twin_state = crate::cmd::insert::compare_hf_state(&s_twin.doc).expect("Compare recorded gained twin slot");
    assert_eq!(twin_state.inserted.len(), 1);
    assert_eq!(twin_state.inserted[0].author.as_ref(), "Compare");
    assert_eq!(twin_state.inserted[0].date.as_ref(), pinned_date.as_str(), "Compare date must actually collide with native revision date");
    assert_eq!(twin_state.inserted[0].native_before, 1, "coincidental native twin detected before Compare gain");
    let twin_cmp_path = tmp.path("twin-cmp.docx");
    crate::io::save_path(&twin_cmp_path, &s_twin.doc).unwrap();
    let mut s_twin_rt = Session::new(crate::io::open_path(&twin_cmp_path).unwrap());
    s_twin_rt.sel = crate::Selection::caret(Pos::body(0, 3));
    s_twin_rt.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    s_twin_rt.run("review.rejectAll", &json!({})).unwrap();
    let twin_rej_path = tmp.path("twin-rej.docx");
    crate::io::save_path(&twin_rej_path, &s_twin_rt.doc).unwrap();
    let twin_rej = crate::io::open_path(&twin_rej_path).unwrap();
    assert_no_dangling_or_orphaned_hf(&twin_rej, "twin-rej");
    let twin_secs = twin_rej.sections();
    assert_eq!(twin_secs.len(), 5);
    assert!(twin_secs[1].1.headers.default.is_some(), "pre-existing native twin keeps explicit header slot (resolved in place)");
    assert_eq!(twin_secs[2].1.headers.default, None, "Compare-inserted slot is still stripped after split");
}

/// #6276 Astra finding 2 (thread 4872740696): the final-slot fingerprint must cover inline
/// objects (fields, pictures, text boxes) and their referenced content so replacing an obsolete
/// final header with a fresh untracked header containing a distinct field (`PAGE` "1" -> `NUMPAGES`
/// "9"), picture, or text box invalidates removal and survives Accept All, while the unchanged
/// control still clears the obsolete reference.
#[test]
fn post_compare_field_or_object_replacement_in_final_header_survives_accept_all() {
    use wordcraft_doc::para::{Float, InlineObject, ShapeKind};

    let tmp = TempTestDir::new("wc-cmp-6276-field-replace");

    let field_para = |instr: &str, result: &str| -> Arc<Block> {
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Field { instr: instr.into(), result: result.into(), locked: false, dirty: false, code: false, form: String::new() },
            &CharProps::default(),
        )
        .unwrap();
        Arc::new(Block::Para(p))
    };

    // Case 1 (exact Astra reproducer): X, A, B, C where X and C share a header with PAGE ("1"),
    // A has its own header, B inherits A. Compare against X, A, B, reopen, replace final ref with
    // fresh untracked header containing NUMPAGES ("9"), save/reopen, Accept All.
    let mut base = Document::new();
    let h_page = base.add_part(PartKind::Header, vec![field_para("PAGE", "1")]);
    let h_a = add_hf(&mut base, false, "A Header");
    base.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_page), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps::default()),
        text_para("Section C body."),
    ];
    base.last_section.headers.default = Some(h_page);

    let mut rev = Document::new();
    let rh_page = rev.add_part(PartKind::Header, vec![field_para("PAGE", "1")]);
    let rh_a = add_hf(&mut rev, false, "A Header");
    rev.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_page), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];

    let (_, pending) = compare_and_roundtrip(&tmp, "field-cmp", base, &rev);

    // Replace only the final reference with a fresh untracked NUMPAGES ("9") header.
    let mut edited = pending.clone();
    let h_numpages = edited.add_part(PartKind::Header, vec![field_para("NUMPAGES", "9")]);
    edited.last_section.headers.default = Some(h_numpages);
    let edited_path = tmp.path("field-edited.docx");
    crate::io::save_path(&edited_path, &edited).unwrap();
    let edited_rt = crate::io::open_path(&edited_path).unwrap();
    assert_eq!(live_part_text(&edited_rt, edited_rt.last_section.headers.default.unwrap()), "9");

    let acc = resolve_and_roundtrip(&tmp, "field-acc", edited_rt, true);
    assert_no_dangling_or_orphaned_hf(&acc, "field-acc");
    assert_eq!(acc.sections().len(), 3);
    assert_part_live(&acc, acc.sections()[0].1.headers.default.expect("X keeps PAGE 1"), "1", "field-acc-x");
    assert_part_live(&acc, acc.sections()[1].1.headers.default.expect("A keeps A Header"), "A Header", "field-acc-a");
    let final_id = acc.last_section.headers.default.expect("fresh NUMPAGES replacement header MUST survive Accept All");
    assert_part_live(&acc, final_id, "9", "field-acc-final");

    // Unchanged control: Accept All clears the obsolete PAGE final reference so B inherits A, while X keeps 1.
    let acc_ctrl = resolve_and_roundtrip(&tmp, "field-ctrl-acc", pending, true);
    assert_no_dangling_or_orphaned_hf(&acc_ctrl, "field-ctrl-acc");
    assert_eq!(acc_ctrl.sections().len(), 3);
    assert_part_live(&acc_ctrl, acc_ctrl.sections()[0].1.headers.default.expect("X keeps PAGE 1"), "1", "field-ctrl-x");
    assert_eq!(acc_ctrl.last_section.headers.default, None, "unchanged obsolete PAGE ref clears so B inherits A");

    // Case 2: Text-box header replacement (same single placeholder object, different referenced text-box content).
    let mut tb_base = Document::new();
    let tb1 = tb_base.add_part(PartKind::TextBox, vec![text_para("Old Box")]);
    let mut tb_p1 = Paragraph::new();
    tb_p1
        .insert_object(
            0,
            InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 72.0,
                h: 24.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Float::default(),
                story: Some(tb1),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            &CharProps::default(),
        )
        .unwrap();
    let h_tb1 = tb_base.add_part(PartKind::Header, vec![Arc::new(Block::Para(tb_p1))]);
    let h_tb_a = add_hf(&mut tb_base, false, "A Header");
    tb_base.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_tb1), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_tb_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps::default()),
        text_para("Section C body."),
    ];
    tb_base.last_section.headers.default = Some(h_tb1);

    let mut tb_rev = Document::new();
    let rtb1 = tb_rev.add_part(PartKind::TextBox, vec![text_para("Old Box")]);
    let mut rtb_p1 = Paragraph::new();
    rtb_p1
        .insert_object(
            0,
            InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 72.0,
                h: 24.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Float::default(),
                story: Some(rtb1),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            &CharProps::default(),
        )
        .unwrap();
    let rh_tb1 = tb_rev.add_part(PartKind::Header, vec![Arc::new(Block::Para(rtb_p1))]);
    let rh_tb_a = add_hf(&mut tb_rev, false, "A Header");
    tb_rev.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_tb1), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(rh_tb_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];

    let (_, tb_pending) = compare_and_roundtrip(&tmp, "tb-replace", tb_base, &tb_rev);
    let mut tb_edited = tb_pending;
    let tb_new = tb_edited.add_part(PartKind::TextBox, vec![text_para("New Live Box")]);
    let mut tb_p_new = Paragraph::new();
    tb_p_new
        .insert_object(
            0,
            InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 72.0,
                h: 24.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Float::default(),
                story: Some(tb_new),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            &CharProps::default(),
        )
        .unwrap();
    let h_tb_new = tb_edited.add_part(PartKind::Header, vec![Arc::new(Block::Para(tb_p_new))]);
    tb_edited.last_section.headers.default = Some(h_tb_new);
    let tb_edited_path = tmp.path("tb-edited.docx");
    crate::io::save_path(&tb_edited_path, &tb_edited).unwrap();
    let tb_edited_rt = crate::io::open_path(&tb_edited_path).unwrap();

    let tb_acc = resolve_and_roundtrip(&tmp, "tb-acc", tb_edited_rt, true);
    assert_no_dangling_or_orphaned_hf(&tb_acc, "tb-acc");
    let kept_tb_hdr = tb_acc.last_section.headers.default.expect("replacement text-box header survives Accept All");
    let kept_tb_story = tb_acc.parts[&kept_tb_hdr].blocks[0].as_para().unwrap().objects[0].text_box().unwrap();
    assert_eq!(live_part_text(&tb_acc, kept_tb_story), "New Live Box");
}

/// #6276 Astra finding 3 (residual of thread 4872740710): neither a trailing punctuation character
/// in character-level diff (`"Old."` -> `"New."`) nor an unrelated matching explicit footer on both
/// sides may suppress a replacement header on an inserted break; section identity and individual
/// slot decisions stay separate, while genuinely shared text + unchanged header continues to pass.
#[test]
fn terminal_punctuation_or_common_footer_does_not_suppress_replacement_header() {
    let tmp = TempTestDir::new("wc-cmp-6276-punct-footer");

    let run_case = |tag: &str, orig_text: &str, rev_text: &str, orig_hdr: &str, rev_hdr: &str, common_footer: bool, level: &str| {
        let mut base = Document::new();
        let h_old = add_hf(&mut base, false, orig_hdr);
        let h_end = add_hf(&mut base, false, "End Header");
        let f_common = common_footer.then(|| add_hf(&mut base, true, "Common Footer"));
        let mut p_old = Paragraph::with_text(orig_text, CharProps::default());
        p_old.section = Some(Box::new(SectionProps {
            headers: HeaderSet { default: Some(h_old), ..Default::default() },
            footers: HeaderSet { default: f_common, ..Default::default() },
            ..Default::default()
        }));
        base.body = vec![Arc::new(Block::Para(p_old)), text_para("Keep End")];
        base.last_section.headers.default = Some(h_end);

        let mut rev = Document::new();
        let rh_new = add_hf(&mut rev, false, rev_hdr);
        let rh_end = add_hf(&mut rev, false, "End Header");
        let rf_common = common_footer.then(|| add_hf(&mut rev, true, "Common Footer"));
        rev.body = vec![
            text_para(rev_text),
            break_para(SectionProps {
                headers: HeaderSet { default: Some(rh_new), ..Default::default() },
                footers: HeaderSet { default: rf_common, ..Default::default() },
                ..Default::default()
            }),
            text_para("Keep End"),
        ];
        rev.last_section.headers.default = Some(rh_end);

        let rev_path = tmp.path(&format!("{tag}-rev.docx"));
        crate::io::save_path(&rev_path, &rev).unwrap();
        let mut s = Session::new(base.clone());
        s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "level": level, "showIn": "new"})).unwrap();
        let cmp_path = tmp.path(&format!("{tag}-cmp.docx"));
        crate::io::save_path(&cmp_path, &s.doc).unwrap();
        let reopened = crate::io::open_path(&cmp_path).unwrap();
        assert_no_dangling_or_orphaned_hf(&reopened, &format!("{tag}-rt"));

        let acc = resolve_and_roundtrip(&tmp, &format!("{tag}-acc"), reopened.clone(), true);
        assert_no_dangling_or_orphaned_hf(&acc, &format!("{tag}-acc"));
        assert_eq!(acc.sections().len(), 2, "{tag}: 2 sections after Accept All");
        assert_part_live(&acc, acc.sections()[0].1.headers.default.expect("surviving header"), rev_hdr, &format!("{tag}-acc-h"));
        assert_part_live(&acc, acc.last_section.headers.default.expect("end header"), "End Header", &format!("{tag}-acc-end"));
        if common_footer {
            assert_part_live(
                &acc,
                acc.sections()[0].1.footers.default.expect("common footer survives Accept All"),
                "Common Footer",
                &format!("{tag}-acc-f"),
            );
        }
        if orig_hdr != rev_hdr {
            assert!(
                !stored_hf_ids(&acc).iter().any(|&id| live_part_text(&acc, id).contains(orig_hdr)),
                "{tag}: replaced original header must not survive Accept All"
            );
        }

        let rej = resolve_and_roundtrip(&tmp, &format!("{tag}-rej"), reopened, false);
        assert_no_dangling_or_orphaned_hf(&rej, &format!("{tag}-rej"));
        assert_eq!(rej.sections().len(), 2, "{tag}: 2 sections after Reject All");
        assert_part_live(&rej, rej.sections()[0].1.headers.default.expect("restored header"), orig_hdr, &format!("{tag}-rej-h"));
        assert_part_live(&rej, rej.last_section.headers.default.expect("end header"), "End Header", &format!("{tag}-rej-end"));
        if common_footer {
            assert_part_live(
                &rej,
                rej.sections()[0].1.footers.default.expect("common footer survives Reject All"),
                "Common Footer",
                &format!("{tag}-rej-f"),
            );
        }
        if orig_hdr != rev_hdr {
            assert!(
                !stored_hf_ids(&rej).iter().any(|&id| live_part_text(&rej, id).contains(rev_hdr)),
                "{tag}: replacement header must not survive Reject All"
            );
        }
    };

    // Shape 1: terminal period in both word and character modes.
    run_case("punct-word", "Old.", "New.", "Old Header", "New Header", false, "word");
    run_case("punct-char", "Old.", "New.", "Old Header", "New Header", false, "character");

    // Shape 2: common unchanged explicit footer on both sides in both word and character modes.
    run_case("footer-word", "Old", "New", "Old Header", "New Header", true, "word");
    run_case("footer-char", "Old", "New", "Old Header", "New Header", true, "character");

    // Shared-text with replacement header + common footer also replaces only the header.
    run_case("shared-replace-word", "Shared intro old", "Shared intro new", "Old Header", "New Header", true, "word");
    run_case("shared-replace-char", "Shared intro old", "Shared intro new", "Old Header", "New Header", true, "character");

    // Control: genuinely shared text with identical header stays preserved in both modes.
    run_case("shared-ctrl-word", "Shared intro old", "Shared intro new", "Shared Header", "Shared Header", true, "word");
    run_case("shared-ctrl-char", "Shared intro old", "Shared intro new", "Shared Header", "Shared Header", true, "character");
}

/// #6276 Astra finding 4: pre-table empty-paragraph cleanup is provenance-gated to Compare-produced
/// inline-section separators on Reject All and must never change native (non-Compare) revision
/// resolution for `[A, empty tracked para, Table, Tail]` on Accept All, Reject All, or single-change
/// Accept/Reject.
#[test]
fn native_tracked_empty_paragraph_before_table_is_unchanged_by_compare_separator_cleanup() {
    use wordcraft_doc::{Pos, Revision, RevisionKind, table::Table};

    let tmp = TempTestDir::new("wc-cmp-6276-native-pre-table");
    let make_table = |cell_text: &str| -> Arc<Block> {
        let mut t = Table::new(1, 1, 200.0);
        t.rows[0].cells[0].blocks = vec![text_para(cell_text)];
        Arc::new(Block::Table(t))
    };

    // Case 1: Native inserted empty paragraph before a table — Reject All and single Reject keep 4 blocks.
    let mut native_ins = Document::new();
    native_ins.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-12-01T00:00:00Z"));
    let mut ins_p = Paragraph::new();
    ins_p.mark.ins = Some(0);
    native_ins.body = vec![text_para("Alpha"), Arc::new(Block::Para(ins_p)), make_table("Cell"), text_para("Tail")];

    let mut s_rej_all = Session::new(native_ins.clone());
    s_rej_all.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_rej_all.doc.body.len(), 4, "native Reject All preserves 4 blocks before table");
    assert!(s_rej_all.doc.body[1].as_para().is_some_and(|p| p.is_empty() && p.mark.ins.is_none()));
    assert!(s_rej_all.doc.body[2].as_table().is_some());

    let mut s_rej_one = Session::new(native_ins);
    s_rej_one.sel = crate::Selection::caret(Pos::body(1, 0));
    s_rej_one.run("review.reject", &json!({})).unwrap();
    assert_eq!(s_rej_one.doc.body.len(), 4, "native single Reject preserves 4 blocks before table");

    // Case 2: Native deleted empty paragraph before a table — Accept All and single Accept keep 4 blocks.
    let mut native_del = Document::new();
    native_del.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-12-01T00:00:00Z"));
    let mut del_p = Paragraph::new();
    del_p.mark.del = Some(0);
    native_del.body = vec![text_para("Alpha"), Arc::new(Block::Para(del_p)), make_table("Cell"), text_para("Tail")];

    let mut s_acc_all = Session::new(native_del.clone());
    s_acc_all.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_acc_all.doc.body.len(), 4, "native Accept All preserves 4 blocks before table");
    assert!(s_acc_all.doc.body[1].as_para().is_some_and(|p| p.is_empty() && p.mark.del.is_none()));
    assert!(s_acc_all.doc.body[2].as_table().is_some());

    let mut s_acc_one = Session::new(native_del);
    s_acc_one.sel = crate::Selection::caret(Pos::body(1, 0));
    s_acc_one.run("review.accept", &json!({})).unwrap();
    assert_eq!(s_acc_one.doc.body.len(), 4, "native single Accept preserves 4 blocks before table");

    // Case 3: Even with a native section break on the empty inserted paragraph (no Compare provenance),
    // Reject All keeps 4 blocks (drops the break, does not delete the native paragraph).
    let mut native_sect = Document::new();
    native_sect.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-12-01T00:00:00Z"));
    native_sect.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-12-01T00:00:00Z"));
    let mut a_del = Paragraph::with_text("Alpha", CharProps::default());
    a_del.mark.del = Some(0);
    let mut sect_ins = Paragraph::new();
    sect_ins.section = Some(Box::new(SectionProps::default()));
    sect_ins.mark.ins = Some(1);
    native_sect.body = vec![Arc::new(Block::Para(a_del)), Arc::new(Block::Para(sect_ins)), make_table("Cell"), text_para("Tail")];
    let mut s_native_sect = Session::new(native_sect);
    s_native_sect.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_native_sect.doc.body.len(), 4, "without Compare provenance, pre-table para is preserved");

    // Case 4: Reverse Compare direction (`[Alpha (inline break), Table, Tail]` -> `[Alpha, Table, Tail]`)
    // also cleans up the Compare-produced separator cleanly on Reject All and Accept All.
    let mut base_rev = Document::new();
    let mut p_brk = Paragraph::with_text("Alpha", CharProps::default());
    p_brk.section = Some(Box::new(SectionProps::default()));
    base_rev.body = vec![Arc::new(Block::Para(p_brk)), make_table("Cell"), text_para("Tail")];

    let mut rev_plain = Document::new();
    rev_plain.body = vec![text_para("Alpha"), make_table("Cell"), text_para("Tail")];

    let (_, rt_rev) = compare_and_roundtrip(&tmp, "sep-tbl-rev", base_rev, &rev_plain);
    let acc_rev = resolve_and_roundtrip(&tmp, "sep-tbl-rev-acc", rt_rev.clone(), true);
    assert_eq!(acc_rev.body.len(), 3);
    assert!(acc_rev.body[0].as_para().is_some_and(|p| p.plain_text() == "Alpha" && p.section.is_none()));
    assert!(acc_rev.body[1].as_table().is_some());

    let rej_rev = resolve_and_roundtrip(&tmp, "sep-tbl-rev-rej", rt_rev, false);
    assert_eq!(rej_rev.body.len(), 3);
    assert!(rej_rev.body[0].as_para().is_some_and(|p| p.plain_text() == "Alpha" && p.section.is_some()));
    assert!(rej_rev.body[1].as_table().is_some());
}

/// #6276 Astra finding 5: when 200 surviving sections adopt references to one shared 64 KiB header
/// part, fingerprinting and verification must scale with distinct stored parts (<= 1 fingerprint
/// per distinct part per pass), not O(references * story bytes), across adoption, chained Compare
/// pruning, Accept All, and Reject All; `compare_hf_state` also deduplicates crafted duplicate
/// records read from DOCX.
#[test]
fn shared_large_header_across_200_sections_is_fingerprinted_once_per_operation() {
    let tmp = TempTestDir::new("wc-cmp-6276-shared-200");
    const SECTIONS: usize = 200;

    // Original: leading Cover (own header) + 200 surviving sections with no explicit header.
    let mut base = Document::new();
    let h_cover = add_hf(&mut base, false, "Cover Header");
    base.body = Vec::with_capacity(SECTIONS * 2 + 2);
    base.body.push(text_para("Deleted Cover Section."));
    base.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(h_cover), ..Default::default() }, ..Default::default() }));
    for i in 0..SECTIONS {
        base.body.push(text_para(&format!("Surviving body paragraph {i}.")));
        if i + 1 < SECTIONS {
            base.body.push(break_para(SectionProps::default()));
        }
    }

    // Revised: Cover deleted; all 200 surviving sections explicitly reference ONE 64 KiB header part.
    let mut rev = Document::new();
    let big_text = "SharedHeader64K ".repeat(4096); // 64 KiB
    let h_shared = add_hf(&mut rev, false, &big_text);
    rev.body = Vec::with_capacity(SECTIONS * 2);
    for i in 0..SECTIONS {
        rev.body.push(text_para(&format!("Surviving body paragraph {i}.")));
        if i + 1 < SECTIONS {
            rev.body.push(break_para(SectionProps { headers: HeaderSet { default: Some(h_shared), ..Default::default() }, ..Default::default() }));
        }
    }
    rev.last_section.headers.default = Some(h_shared);

    let rev_path = tmp.path("shared200-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    // 1. Adoption during Compare: 200 references to 1 adopted part must fingerprint that part ONCE.
    crate::cmd::insert::reset_hf_fingerprint_calls();
    let mut s = Session::new(base.clone());
    s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();
    let cmp_fp_calls = crate::cmd::insert::hf_fingerprint_calls();
    assert!(
        cmp_fp_calls <= 2,
        "200 references to one 64 KiB shared header must fingerprint once on adoption, not per reference (got {cmp_fp_calls})"
    );
    let st = crate::cmd::insert::compare_hf_state(&s.doc).expect("Compare recorded inserted slots");
    assert_eq!(st.inserted.len(), SECTIONS);

    let cmp_path = tmp.path("shared200-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let pending = crate::io::open_path(&cmp_path).unwrap();

    // 2. Reject All: verifying and clearing all 200 references must fingerprint the shared part ONCE.
    crate::cmd::insert::reset_hf_fingerprint_calls();
    let mut s_rej = Session::new(pending.clone());
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_fp_calls = crate::cmd::insert::hf_fingerprint_calls();
    assert!(rej_fp_calls <= 2, "Reject All over 200 references to one 64 KiB header must fingerprint once, not per entry (got {rej_fp_calls})");
    assert_no_dangling_or_orphaned_hf(&s_rej.doc, "shared200-rej");
    assert_eq!(s_rej.doc.sections().len(), SECTIONS + 1);
    assert_part_live(&s_rej.doc, s_rej.doc.sections()[0].1.headers.default.unwrap(), "Cover Header", "shared200-rej-cover");
    for sec_idx in 1..=SECTIONS {
        assert_eq!(s_rej.doc.sections()[sec_idx].1.headers.default, None, "section {sec_idx} stripped back to inherited");
    }

    // 3. Chained no-op Compare pruning over 200 entries must also fingerprint the shared part ONCE.
    let pending_copy = tmp.path("shared200-pending-copy.docx");
    crate::io::save_path(&pending_copy, &pending).unwrap();
    crate::cmd::insert::reset_hf_fingerprint_calls();
    let mut s_noop = Session::new(pending.clone());
    s_noop.run("review.compare", &json!({"path": pending_copy.to_string_lossy(), "showIn": "new"})).unwrap();
    let noop_fp_calls = crate::cmd::insert::hf_fingerprint_calls();
    assert!(noop_fp_calls <= 2, "Chained no-op Compare over 200 entries must cache per-part fingerprints (got {noop_fp_calls})");

    // 4. Accept All retains the shared header cleanly across all 200 surviving sections.
    let mut s_acc = Session::new(pending);
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_no_dangling_or_orphaned_hf(&s_acc.doc, "shared200-acc");
    assert_eq!(s_acc.doc.sections().len(), SECTIONS);
    assert_eq!(stored_hf_ids(&s_acc.doc).len(), 1, "exactly one shared header part stored");

    // 5. `compare_hf_state` deduplicates duplicate records read from DOCX metadata.
    let mut dup_doc = Document::new();
    let dup_entry = crate::cmd::insert::InsertedHfSlot {
        sec: Some(0),
        slot: 0,
        author: Arc::from("Compare"),
        date: Arc::from(""),
        fingerprint: 42,
        staged_on_deleted_break: false,
        native_before: 0,
        native_after: 0,
        compare_before: 0,
        compare_after: 0,
    };
    let dup_state = crate::cmd::insert::CompareHfState {
        removed: vec![
            crate::cmd::insert::RemovedHfSlot { sec: None, slot: 0, author: Arc::from("Compare"), date: Arc::from(""), fingerprint: 7 },
            crate::cmd::insert::RemovedHfSlot { sec: None, slot: 0, author: Arc::from("Compare"), date: Arc::from(""), fingerprint: 8 },
            crate::cmd::insert::RemovedHfSlot { sec: None, slot: 9, author: Arc::from("Compare"), date: Arc::from(""), fingerprint: 9 },
        ],
        inserted: vec![dup_entry.clone(); 50],
        sep_carriers: vec![
            crate::cmd::insert::CompareSepCarrier {
                block_idx: 1,
                author: Arc::from("Compare"),
                date: Arc::from(""),
                sep_has_section: true,
                prev_fp: 11,
                table_fp: 22,
            },
            crate::cmd::insert::CompareSepCarrier {
                block_idx: 1,
                author: Arc::from("Compare"),
                date: Arc::from(""),
                sep_has_section: true,
                prev_fp: 11,
                table_fp: 22,
            },
        ],
    };
    crate::cmd::insert::try_set_compare_hf_state(&mut dup_doc, &dup_state).unwrap();
    let parsed = crate::cmd::insert::compare_hf_state(&dup_doc).expect("valid deduplicated state");
    assert_eq!(parsed.removed.len(), 1, "invalid slots dropped and duplicates collapsed");
    assert_eq!(parsed.inserted.len(), 1, "50 duplicate inserted entries collapsed to 1");
    assert_eq!(parsed.sep_carriers.len(), 1, "duplicate sep_carriers collapsed to 1");
}

/// #6276 Astra round-2 finding 1: interned revision keys keep Compare HF evidence well below the
/// 4 MiB reader cap even for 1,000 sections × 6 slots with a 160-character 4-byte UTF-8 author
/// label (6,000 entries, ~640-byte author), so Reject All restores 1 direct slot instead of
/// fabricating 6,001 explicit empty overrides; and evidence that still cannot fit fails Compare
/// explicitly instead of returning an unresolvable comparison.
#[test]
fn interned_hf_evidence_survives_1000_sections_long_author_and_fails_explicitly_on_overflow() {
    let tmp = TempTestDir::new("wc-cmp-6276-interned-1000");
    const SECTIONS: usize = 1_000;

    // Original: Cover with 1 default header + 1,000 sections with distinct body paragraphs and no direct slots.
    let mut base = Document::new();
    base.settings.even_odd_headers = true;
    let h_cover = add_hf(&mut base, false, "Cover Header");
    base.body = Vec::with_capacity(SECTIONS * 2 + 2);
    base.body.push(text_para("Cover Section Body."));
    base.body.push(break_para(SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(h_cover), ..Default::default() },
        ..Default::default()
    }));
    for i in 0..SECTIONS {
        base.body.push(text_para(&format!("Follower section paragraph {i}.")));
        if i + 1 < SECTIONS {
            base.body.push(break_para(SectionProps { title_page: true, ..Default::default() }));
        }
    }
    base.last_section.title_page = true;

    // Revised: Cover deleted; all 1,000 surviving sections share the same 6 header/footer parts.
    let mut rev = Document::new();
    rev.settings.even_odd_headers = true;
    let hd = add_hf(&mut rev, false, "Shared Default Header");
    let hf = add_hf(&mut rev, false, "Shared First Header");
    let he = add_hf(&mut rev, false, "Shared Even Header");
    let fd = add_hf(&mut rev, true, "Shared Default Footer");
    let ff = add_hf(&mut rev, true, "Shared First Footer");
    let fe = add_hf(&mut rev, true, "Shared Even Footer");
    let six_slots = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(hd), first: Some(hf), even: Some(he) },
        footers: HeaderSet { default: Some(fd), first: Some(ff), even: Some(fe) },
        ..Default::default()
    };
    rev.body = Vec::with_capacity(SECTIONS * 2);
    for i in 0..SECTIONS {
        rev.body.push(text_para(&format!("Follower section paragraph {i}.")));
        if i + 1 < SECTIONS {
            rev.body.push(break_para(six_slots.clone()));
        }
    }
    rev.last_section = six_slots;

    let rev_path = tmp.path("interned1000-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    // 160 copies of U+10400 (640 UTF-8 bytes): previously expanded to 4.43 MiB > 4 MiB cap.
    let long_author: String = "\u{10400}".repeat(160);
    let mut s = Session::new(base.clone());
    s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "author": long_author, "showIn": "new"})).unwrap();

    let st = crate::cmd::insert::compare_hf_state(&s.doc).expect("interned evidence readable in memory");
    assert_eq!(st.inserted.len(), SECTIONS * 6, "all 6,000 inserted slot entries retained");

    let count_direct_slots = |doc: &Document| -> usize {
        doc.sections()
            .into_iter()
            .map(|(_, sec)| {
                [sec.headers.default, sec.headers.first, sec.headers.even, sec.footers.default, sec.footers.first, sec.footers.even]
                    .into_iter()
                    .flatten()
                    .count()
            })
            .sum()
    };

    // Reject All in memory: restores Cover (1 direct slot) with zero fabricated follower overrides.
    let mut s_rej_mem = Session::new(s.doc.clone());
    s_rej_mem.run("review.rejectAll", &json!({})).unwrap();
    assert_no_dangling_or_orphaned_hf(&s_rej_mem.doc, "interned1000-rej-mem");
    assert_eq!(s_rej_mem.doc.sections().len(), SECTIONS + 1);
    assert_eq!(count_direct_slots(&s_rej_mem.doc), 1, "in-memory Reject All must not fabricate follower overrides");
    assert_part_live(&s_rej_mem.doc, s_rej_mem.doc.sections()[0].1.headers.default.unwrap(), "Cover Header", "interned1000-rej-mem-cover");

    // Reject All after DOCX round-trip: agrees with in-memory resolution.
    let cmp_path = tmp.path("interned1000-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();
    let st_rt = crate::cmd::insert::compare_hf_state(&reopened).expect("interned evidence readable after DOCX round-trip");
    assert_eq!(st_rt.inserted.len(), SECTIONS * 6);
    let mut s_rej_rt = Session::new(reopened);
    s_rej_rt.run("review.rejectAll", &json!({})).unwrap();
    assert_no_dangling_or_orphaned_hf(&s_rej_rt.doc, "interned1000-rej-rt");
    assert_eq!(s_rej_rt.doc.sections().len(), SECTIONS + 1);
    assert_eq!(count_direct_slots(&s_rej_rt.doc), 1, "reopened Reject All must not fabricate follower overrides");
    assert_part_live(&s_rej_rt.doc, s_rej_rt.doc.sections()[0].1.headers.default.unwrap(), "Cover Header", "interned1000-rej-rt-cover");

    // Explicit failure when evidence still cannot fit within the reader's 4 MiB bound:
    // Compare must return an error and roll back rather than producing an unresolvable result.
    let mut small_base = Document::new();
    let sh_cover = add_hf(&mut small_base, false, "Cover H");
    small_base.body = vec![
        text_para("Cover."),
        break_para(SectionProps { headers: HeaderSet { default: Some(sh_cover), ..Default::default() }, ..Default::default() }),
        text_para("Keep."),
    ];
    let mut small_rev = Document::new();
    let sh_gain = add_hf(&mut small_rev, false, "Gain H");
    small_rev.body = vec![text_para("Keep.")];
    small_rev.last_section.headers.default = Some(sh_gain);
    let small_rev_path = tmp.path("overflow-rev.docx");
    crate::io::save_path(&small_rev_path, &small_rev).unwrap();

    let huge_author = "A".repeat(4 * 1024 * 1024 + 128);
    let mut s_fail = Session::new(small_base.clone());
    let err = s_fail.run("review.compare", &json!({"path": small_rev_path.to_string_lossy(), "author": huge_author, "showIn": "new"}));
    assert!(err.is_err(), "oversized HF evidence must fail review.compare explicitly instead of silently dropping evidence");
    assert_eq!(s_fail.doc.sections().len(), 2, "failed review.compare leaves session document rolled back");
    assert!(crate::cmd::insert::compare_hf_state(&s_fail.doc).is_none());

    // Bounded reader check: raw XML larger than 4 MiB in passthrough is rejected, and writer
    // rejects states exceeding MAX_COMPARE_HF_INSERTED (65,536) entries explicitly.
    let mut over_doc = Document::new();
    let mut too_many = crate::cmd::insert::CompareHfState::default();
    let auth: Arc<str> = Arc::from("Compare");
    let dt: Arc<str> = Arc::from("");
    for sec in 0..=65_536usize {
        too_many.inserted.push(crate::cmd::insert::InsertedHfSlot {
            sec: Some(sec),
            slot: 0,
            author: Arc::clone(&auth),
            date: Arc::clone(&dt),
            fingerprint: 1,
            staged_on_deleted_break: false,
            native_before: 0,
            native_after: 0,
            compare_before: 0,
            compare_after: 0,
        });
    }
    assert!(
        crate::cmd::insert::try_set_compare_hf_state(&mut over_doc, &too_many).is_err(),
        "writer refuses >65,536 inserted entries instead of silently truncating on read"
    );
    assert!(crate::cmd::insert::compare_hf_state(&over_doc).is_none());
}

/// #6276 Astra round-2 finding 2: when two Compare-gained headers surround a native wholly-inserted
/// header with the exact same author, second, and text (whether the two Compare gains share one
/// part or use distinct parts, with or without a post-Compare continuous split, or when one gain
/// is edited before Reject All), Reject All must clear only Compare's gains and preserve the
/// middle native header as an explicit (empty) override.
#[test]
fn surrounding_compare_gains_preserve_middle_native_inserted_header_on_reject() {
    struct PinNowGuard;
    impl Drop for PinNowGuard {
        fn drop(&mut self) {
            crate::cmd::TEST_NOW.with(|c| c.set(None));
        }
    }
    crate::cmd::TEST_NOW.with(|c| c.set(Some(1_765_000_123)));
    let _pin_now = PinNowGuard;
    let native_rev_template = crate::cmd::made_revision(RevisionKind::Insert, "Compare".into(), crate::cmd::now_iso());
    let pinned_date = native_rev_template.date.clone();

    let tmp = TempTestDir::new("wc-cmp-6276-surround-native");

    for (label, shared_gain) in [("shared-gain", true), ("distinct-gains", false)] {
        let mut base = Document::new();
        base.revisions.push(native_rev_template.clone());
        let mut native_p = Paragraph::with_text("Same Header", CharProps { ins: Some(0), ..Default::default() });
        native_p.mark.ins = Some(0);
        let h_native = base.add_part(PartKind::Header, vec![Arc::new(Block::Para(native_p))]);
        let h_drop = add_hf(&mut base, false, "Drop H");
        let h_end = add_hf(&mut base, false, "End H");
        base.body = vec![
            text_para("First section body."),
            break_para(SectionProps::default()),
            text_para("Native middle section body."),
            break_para(SectionProps { headers: HeaderSet { default: Some(h_native), ..Default::default() }, ..Default::default() }),
            text_para("Third section body."),
            break_para(SectionProps::default()),
            text_para("Drop section body."),
            break_para(SectionProps { headers: HeaderSet { default: Some(h_drop), ..Default::default() }, ..Default::default() }),
            text_para("End section body."),
        ];
        base.last_section.headers.default = Some(h_end);

        let mut rev = Document::new();
        let r_first = add_hf(&mut rev, false, "Same Header");
        let r_native = add_hf(&mut rev, false, "Same Header");
        let r_third = if shared_gain { r_first } else { add_hf(&mut rev, false, "Same Header") };
        let r_end = add_hf(&mut rev, false, "End H");
        rev.body = vec![
            text_para("First section body."),
            break_para(SectionProps { headers: HeaderSet { default: Some(r_first), ..Default::default() }, ..Default::default() }),
            text_para("Native middle section body."),
            break_para(SectionProps { headers: HeaderSet { default: Some(r_native), ..Default::default() }, ..Default::default() }),
            text_para("Third section body."),
            break_para(SectionProps { headers: HeaderSet { default: Some(r_third), ..Default::default() }, ..Default::default() }),
            text_para("End section body."),
        ];
        rev.last_section.headers.default = Some(r_end);

        let rev_path = tmp.path(&format!("{label}-rev.docx"));
        crate::io::save_path(&rev_path, &rev).unwrap();

        let mut s = Session::new(base);
        s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "author": "Compare", "showIn": "new"})).unwrap();
        let st = crate::cmd::insert::compare_hf_state(&s.doc).expect("Compare recorded both surrounding gains");
        assert_eq!(st.inserted.len(), 2, "{label}: First and Third recorded");
        assert!(
            st.inserted.iter().all(|e| e.author.as_ref() == "Compare" && e.date.as_ref() == pinned_date.as_str()),
            "{label}: Compare keys must collide with native insertion"
        );

        let cmp_path = tmp.path(&format!("{label}-cmp.docx"));
        crate::io::save_path(&cmp_path, &s.doc).unwrap();
        let reopened = crate::io::open_path(&cmp_path).unwrap();

        // 1. Direct Reject All without any split: First -> inherit, Native -> explicit empty, Third -> inherit.
        let mut s_rej = Session::new(reopened.clone());
        s_rej.run("review.rejectAll", &json!({})).unwrap();
        let rej_path = tmp.path(&format!("{label}-rej.docx"));
        crate::io::save_path(&rej_path, &s_rej.doc).unwrap();
        let rej = crate::io::open_path(&rej_path).unwrap();
        assert_no_dangling_or_orphaned_hf(&rej, &format!("{label}-rej"));
        let secs = rej.sections();
        assert_eq!(secs.len(), 5, "{label}: all 5 original sections restored");
        assert_eq!(secs[0].1.headers.default, None, "{label}: First reverts to inherit");
        let native_id = secs[1].1.headers.default.expect("Native middle section must keep explicit empty header override");
        assert_eq!(live_part_text(&rej, native_id), "", "{label}: native insertion resolves to explicit empty story");
        assert_eq!(secs[2].1.headers.default, None, "{label}: Third reverts to inherit");

        // 2. Continuous split inside First (shifting Native into Third's old ordinal 2!):
        // First_a, First_b -> inherit; Native -> explicit empty; Third -> inherit.
        let mut s_split = Session::new(reopened.clone());
        s_split.sel = crate::Selection::caret(Pos::body(0, 5));
        s_split.run("layout.break", &json!({"kind": "continuous"})).unwrap();
        s_split.run("review.rejectAll", &json!({})).unwrap();
        let split_path = tmp.path(&format!("{label}-split-rej.docx"));
        crate::io::save_path(&split_path, &s_split.doc).unwrap();
        let split_rej = crate::io::open_path(&split_path).unwrap();
        assert_no_dangling_or_orphaned_hf(&split_rej, &format!("{label}-split-rej"));
        let s_secs = split_rej.sections();
        assert_eq!(s_secs.len(), 6, "{label}: split adds 1 section");
        assert_eq!(s_secs[0].1.headers.default, None, "{label}: First_a reverts to inherit");
        assert_eq!(s_secs[1].1.headers.default, None, "{label}: First_b reverts to inherit");
        let split_native_id = s_secs[2].1.headers.default.expect("Native must survive even after shifting into Third's old ordinal");
        assert_eq!(live_part_text(&split_rej, split_native_id), "", "{label}: shifted native resolves to explicit empty story");
        assert_eq!(s_secs[3].1.headers.default, None, "{label}: Third reverts to inherit after split");

        // 3. Distinct gains + user edits First's header before Reject All (no split):
        // First keeps edited text, Native keeps explicit empty, Third reverts to inherit.
        if !shared_gain {
            let mut s_edit = Session::new(reopened);
            let first_pid = s_edit.doc.sections()[0].1.headers.default.unwrap();
            let fresh = add_hf(&mut s_edit.doc, false, "User Edited First");
            if let Some(Block::Para(p)) = s_edit.doc.body.get_mut(1).map(Arc::make_mut)
                && let Some(sec) = p.section.as_deref_mut()
            {
                sec.headers.default = Some(fresh);
            }
            s_edit.doc.parts.remove(&first_pid);
            s_edit.run("review.rejectAll", &json!({})).unwrap();
            assert_no_dangling_or_orphaned_hf(&s_edit.doc, "distinct-edited-first-rej");
            let e_secs = s_edit.doc.sections();
            assert_part_live(&s_edit.doc, e_secs[0].1.headers.default.unwrap(), "User Edited First", "edited-first");
            let e_native = e_secs[1].1.headers.default.expect("Native keeps explicit empty override when First was edited");
            assert_eq!(live_part_text(&s_edit.doc, e_native), "");
            assert_eq!(e_secs[2].1.headers.default, None, "Third still cleared via exact carrier when First was edited");
        }
    }
}

/// #6276 Astra round-2 finding 3 (residual of thread 4872740696): the HF content fingerprint
/// must cover persisted `CharProps.link` targets so replacing an obsolete shared final header
/// with a fresh untracked story having identical display text ("Details") but a new link URL
/// survives Accept All, while the unchanged control still clears back to inheriting A.
#[test]
fn post_compare_link_target_replacement_in_final_header_survives_accept_all() {
    let tmp = TempTestDir::new("wc-cmp-6276-link-replace");

    let add_linked_header = |doc: &mut Document, display: &str, url: &str| -> u32 {
        let p = Paragraph::with_text(display, CharProps { link: Some(url.to_string()), ..Default::default() });
        doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(p))])
    };

    // Original: X, A, B, C where X and C share a header with linked "Details" -> old URL,
    // A owns a different header, and B inherits A.
    let mut base = Document::new();
    let h_shared = add_linked_header(&mut base, "Details", "https://example.org/old");
    let h_a = add_hf(&mut base, false, "Section A Header");
    base.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_shared), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
        break_para(SectionProps::default()),
        text_para("Section C body."),
    ];
    base.last_section.headers.default = Some(h_shared);

    // Revised: delete C (keeping X, A, B with B inheriting A).
    let mut rev = Document::new();
    let r_shared = add_linked_header(&mut rev, "Details", "https://example.org/old");
    let r_a = add_hf(&mut rev, false, "Section A Header");
    rev.body = vec![
        text_para("Section X body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(r_shared), ..Default::default() }, ..Default::default() }),
        text_para("Section A body."),
        break_para(SectionProps { headers: HeaderSet { default: Some(r_a), ..Default::default() }, ..Default::default() }),
        text_para("Section B body."),
    ];
    let rev_path = tmp.path("link-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    let mut s = Session::new(base);
    s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();
    let cmp_path = tmp.path("link-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let pending = crate::io::open_path(&cmp_path).unwrap();

    // Control: unchanged comparison clears obsolete final reference on Accept All (B inherits A).
    let mut s_ctrl = Session::new(pending.clone());
    s_ctrl.run("review.acceptAll", &json!({})).unwrap();
    let ctrl_path = tmp.path("link-ctrl-acc.docx");
    crate::io::save_path(&ctrl_path, &s_ctrl.doc).unwrap();
    let ctrl = crate::io::open_path(&ctrl_path).unwrap();
    assert_no_dangling_or_orphaned_hf(&ctrl, "link-ctrl");
    assert_eq!(ctrl.sections().len(), 3);
    assert_eq!(ctrl.last_section.headers.default, None, "unchanged control clears obsolete shared final slot");

    // Replacement: give the final slot a fresh untracked "Details" story pointing to the new URL,
    // save and reopen, then Accept All -> new link target survives while X keeps the old target.
    let mut edited = pending;
    let h_new = add_linked_header(&mut edited, "Details", "https://example.org/new");
    edited.last_section.headers.default = Some(h_new);
    let edited_path = tmp.path("link-edited.docx");
    crate::io::save_path(&edited_path, &edited).unwrap();
    let edited_rt = crate::io::open_path(&edited_path).unwrap();
    let rt_final_pid = edited_rt.last_section.headers.default.expect("reopened edited final slot present");
    let rt_final_link = edited_rt.parts[&rt_final_pid].blocks[0].as_para().unwrap().props_of_char(0).link.clone();
    assert_eq!(rt_final_link.as_deref(), Some("https://example.org/new"), "new link target persisted across DOCX round-trip");

    let mut s_acc = Session::new(edited_rt);
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_path = tmp.path("link-edited-acc.docx");
    crate::io::save_path(&acc_path, &s_acc.doc).unwrap();
    let acc = crate::io::open_path(&acc_path).unwrap();
    assert_no_dangling_or_orphaned_hf(&acc, "link-edited-acc");
    assert_eq!(acc.sections().len(), 3);
    let final_pid = acc.last_section.headers.default.expect("link-target replacement in final header must survive Accept All");
    assert_part_live(&acc, final_pid, "Details", "link-edited-final");
    assert_eq!(
        acc.parts[&final_pid].blocks[0].as_para().unwrap().props_of_char(0).link.as_deref(),
        Some("https://example.org/new"),
        "surviving final header keeps new link target"
    );
    let x_pid = acc.sections()[0].1.headers.default.expect("X keeps its original shared header");
    assert_eq!(
        acc.parts[&x_pid].blocks[0].as_para().unwrap().props_of_char(0).link.as_deref(),
        Some("https://example.org/old"),
        "X retains original link target"
    );
}

/// #6276 Astra round-2 finding 4: Compare's synthetic pre-table separator cleanup must identify
/// ONLY the specific synthetic paragraph carrier Compare emitted, so a native
/// `[del-mark para, empty ins-mark section-break para, table]` group in the same document with the
/// exact same author and second (both pre-existing before Compare and appended after Compare) is
/// preserved intact on Reject All while Compare's own synthetic separator is removed.
#[test]
fn native_pre_table_separator_with_same_author_and_second_survives_compare_reject_all() {
    struct PinNowGuard;
    impl Drop for PinNowGuard {
        fn drop(&mut self) {
            crate::cmd::TEST_NOW.with(|c| c.set(None));
        }
    }
    crate::cmd::TEST_NOW.with(|c| c.set(Some(1_765_000_456)));
    let _pin_now = PinNowGuard;

    let tmp = TempTestDir::new("wc-cmp-6276-sep-collision");
    let make_table = |cell_text: &str| -> Arc<Block> {
        let mut t = wordcraft_doc::Table::new(1, 1, 200.0);
        t.rows[0].cells[0].blocks = vec![text_para(cell_text)];
        Arc::new(Block::Table(t))
    };

    // Case 1: Mixed document where a native pre-table group with the exact same author and second
    // coexists with a Compare-emitted synthetic pre-table separator elsewhere in the same body.
    let mut base = Document::new();
    let native_del = crate::cmd::made_revision(RevisionKind::Delete, "Compare".into(), crate::cmd::now_iso());
    let native_ins = crate::cmd::made_revision(RevisionKind::Insert, "Compare".into(), crate::cmd::now_iso());
    let pinned_date = native_ins.date.clone();
    base.revisions.push(native_del);
    base.revisions.push(native_ins);

    let mut native_prev = Paragraph::with_text("Native before table", CharProps::default());
    native_prev.mark.del = Some(0);
    let mut native_sep = Paragraph::new();
    native_sep.mark.ins = Some(1);
    native_sep.section = Some(Box::new(SectionProps::default()));

    base.body = vec![
        Arc::new(Block::Para(native_prev.clone())),
        Arc::new(Block::Para(native_sep.clone())),
        make_table("Native Table"),
        text_para("Compare target before table"),
        make_table("Compare Table"),
        text_para("Tail"),
    ];

    // Revised keeps the native group unchanged and adds an inline section break to "Compare target before table".
    let mut rev = Document::new();
    let mut rev_cmp_para = Paragraph::with_text("Compare target before table", CharProps::default());
    rev_cmp_para.section = Some(Box::new(SectionProps::default()));
    rev.body = vec![
        text_para("Native before table"),
        break_para(SectionProps::default()),
        make_table("Native Table"),
        Arc::new(Block::Para(rev_cmp_para)),
        make_table("Compare Table"),
        text_para("Tail"),
    ];
    let rev_path = tmp.path("mixed-sep-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    let mut s = Session::new(base);
    s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "author": "Compare", "showIn": "new"})).unwrap();
    let st = crate::cmd::insert::compare_hf_state(&s.doc).expect("Compare recorded exact synthetic separator carrier");
    assert_eq!(st.sep_carriers.len(), 1, "only Compare's emitted synthetic separator is recorded, not the native group");
    assert_eq!(st.sep_carriers[0].author.as_ref(), "Compare");
    assert_eq!(st.sep_carriers[0].date.as_ref(), pinned_date.as_str(), "Compare date collides with native revision date");
    assert_eq!(st.sep_carriers[0].block_idx, 4, "Compare synthetic separator sits at block 4 (before Compare Table)");

    let cmp_path = tmp.path("mixed-sep-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();

    let mut s_rej = Session::new(reopened);
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_path = tmp.path("mixed-sep-rej.docx");
    crate::io::save_path(&rej_path, &s_rej.doc).unwrap();
    let rej = crate::io::open_path(&rej_path).unwrap();

    // Expected blocks: [Native before table, Native empty para (preserved!), Native Table,
    //                   Compare target before table (no empty sep!), Compare Table, Tail] = 6 blocks.
    assert_eq!(rej.body.len(), 6, "Compare synthetic separator removed while native empty paragraph before table is preserved");
    assert_eq!(rej.body[0].as_para().unwrap().plain_text(), "Native before table");
    assert!(rej.body[1].as_para().is_some_and(|p| p.is_empty()), "native empty paragraph before table preserved");
    assert!(rej.body[2].as_table().is_some());
    assert_eq!(rej.body[3].as_para().unwrap().plain_text(), "Compare target before table");
    assert!(rej.body[4].as_table().is_some(), "Compare synthetic separator before Compare Table removed");
    assert_eq!(rej.body[5].as_para().unwrap().plain_text(), "Tail");

    // Case 2: Appending a native group with the exact same author and second to a pending
    // comparison and reopening must also preserve the appended native empty paragraph on Reject All.
    let mut base2 = Document::new();
    base2.body = vec![text_para("Alpha"), make_table("T1"), text_para("Tail")];
    let mut rev2 = Document::new();
    let mut rev2_alpha = Paragraph::with_text("Alpha", CharProps::default());
    rev2_alpha.section = Some(Box::new(SectionProps::default()));
    rev2.body = vec![Arc::new(Block::Para(rev2_alpha)), make_table("T1"), text_para("Tail")];
    let rev2_path = tmp.path("append-sep-rev.docx");
    crate::io::save_path(&rev2_path, &rev2).unwrap();

    let mut s2 = Session::new(base2);
    s2.run("review.compare", &json!({"path": rev2_path.to_string_lossy(), "author": "Compare", "showIn": "new"})).unwrap();
    let mut pending2 = s2.doc;
    let d_id = pending2.revisions.len() as u32;
    pending2.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, "Compare".into(), crate::cmd::now_iso()));
    let i_id = pending2.revisions.len() as u32;
    pending2.revisions.push(crate::cmd::made_revision(RevisionKind::Insert, "Compare".into(), crate::cmd::now_iso()));
    let mut app_prev = Paragraph::with_text("Appended native", CharProps::default());
    app_prev.mark.del = Some(d_id);
    let mut app_sep = Paragraph::new();
    app_sep.mark.ins = Some(i_id);
    app_sep.section = Some(Box::new(SectionProps::default()));
    pending2.body.push(Arc::new(Block::Para(app_prev)));
    pending2.body.push(Arc::new(Block::Para(app_sep)));
    pending2.body.push(make_table("Appended Table"));
    pending2.body.push(text_para("EndTail"));

    let pending2_path = tmp.path("append-sep-cmp.docx");
    crate::io::save_path(&pending2_path, &pending2).unwrap();
    let mut s2_rej = Session::new(crate::io::open_path(&pending2_path).unwrap());
    s2_rej.run("review.rejectAll", &json!({})).unwrap();
    let rej2_path = tmp.path("append-sep-rej.docx");
    crate::io::save_path(&rej2_path, &s2_rej.doc).unwrap();
    let rej2 = crate::io::open_path(&rej2_path).unwrap();

    // Expected: [Alpha, T1, Tail, Appended native, Appended empty para (preserved!), Appended Table, EndTail] = 7 blocks.
    assert_eq!(rej2.body.len(), 7, "Compare synthetic separator removed while appended native empty paragraph is preserved");
    assert_eq!(rej2.body[0].as_para().unwrap().plain_text(), "Alpha");
    assert!(rej2.body[1].as_table().is_some(), "Compare synthetic separator before T1 removed");
    assert_eq!(rej2.body[2].as_para().unwrap().plain_text(), "Tail");
    assert_eq!(rej2.body[3].as_para().unwrap().plain_text(), "Appended native");
    assert!(rej2.body[4].as_para().is_some_and(|p| p.is_empty()), "appended native empty paragraph before table preserved");
    assert!(rej2.body[5].as_table().is_some());
    assert_eq!(rej2.body[6].as_para().unwrap().plain_text(), "EndTail");
}

/// #6276 Astra round-2 finding 5: when a section's inline break changes to a separate empty break
/// that removes or replaces a header while a later section explicitly shares or inherits that
/// header, Accept All must not resurrect the removed header via `absorb` and must not leave the
/// obsolete part orphaned in memory (`doc.parts`).
#[test]
fn removed_or_replaced_header_does_not_reappear_via_absorb_or_orphan_in_memory() {
    let tmp = TempTestDir::new("wc-cmp-6276-absorb-removed");

    let build_orig = |end_shares_o: bool| -> Document {
        let mut doc = Document::new();
        let h_o = add_hf(&mut doc, false, "Header O");
        let f_common = add_hf(&mut doc, true, "Common Footer");
        let mut p0 = Paragraph::with_text("Shared Old", CharProps::default());
        p0.section = Some(Box::new(SectionProps {
            headers: HeaderSet { default: Some(h_o), ..Default::default() },
            footers: HeaderSet { default: Some(f_common), ..Default::default() },
            ..Default::default()
        }));
        doc.body = vec![Arc::new(Block::Para(p0)), text_para("End")];
        if end_shares_o {
            doc.last_section.headers.default = Some(h_o);
        }
        doc
    };

    let build_rev = |end_shares_o: bool, new_first_hdr: Option<&str>| -> Document {
        let mut doc = Document::new();
        let h_first = new_first_hdr.map(|txt| add_hf(&mut doc, false, txt));
        let h_end = end_shares_o.then(|| add_hf(&mut doc, false, "Header O"));
        let f_common = add_hf(&mut doc, true, "Common Footer");
        doc.body = vec![
            text_para("Shared New"),
            break_para(SectionProps {
                headers: HeaderSet { default: h_first, ..Default::default() },
                footers: HeaderSet { default: Some(f_common), ..Default::default() },
                ..Default::default()
            }),
            text_para("End"),
        ];
        doc.last_section.headers.default = h_end;
        doc
    };

    // Case 1: End explicitly shares O on both sides; first section removes O -> first section has
    // NO header, keeps Common Footer, and End keeps Header O (tested across word & char modes).
    for (label, level) in [("shared-end-word", "word"), ("shared-end-char", "character")] {
        let orig = build_orig(true);
        let rev = build_rev(true, None);
        let rev_path = tmp.path(&format!("{label}-rev.docx"));
        crate::io::save_path(&rev_path, &rev).unwrap();

        let mut s = Session::new(orig);
        s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "level": level, "showIn": "new"})).unwrap();
        let cmp_path = tmp.path(&format!("{label}-cmp.docx"));
        crate::io::save_path(&cmp_path, &s.doc).unwrap();
        let pending = crate::io::open_path(&cmp_path).unwrap();

        // Accept All (verify both in-memory AND after DOCX round-trip).
        let mut s_acc = Session::new(pending.clone());
        s_acc.run("review.acceptAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_acc.doc, &format!("{label}-acc-mem"));
        let acc_path = tmp.path(&format!("{label}-acc.docx"));
        crate::io::save_path(&acc_path, &s_acc.doc).unwrap();
        let acc = crate::io::open_path(&acc_path).unwrap();
        assert_no_dangling_or_orphaned_hf(&acc, &format!("{label}-acc-rt"));
        let secs = acc.sections();
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0].1.headers.default, None, "{label}: removed header O must NOT reappear on first section via absorb");
        assert_part_live(&acc, secs[0].1.footers.default.expect("first keeps common footer"), "Common Footer", label);
        assert_part_live(&acc, secs[1].1.headers.default.expect("End keeps Header O"), "Header O", label);
        assert_eq!(secs[1].1.footers.default, None, "{label}: End still inherits common footer");

        // Reject All restores Header O on both first section and End.
        let mut s_rej = Session::new(pending);
        s_rej.run("review.rejectAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_rej.doc, &format!("{label}-rej-mem"));
        let r_secs = s_rej.doc.sections();
        assert_eq!(r_secs.len(), 2);
        assert_part_live(&s_rej.doc, r_secs[0].1.headers.default.expect("Reject restores O on first"), "Header O", label);
        assert_part_live(&s_rej.doc, r_secs[1].1.headers.default.expect("Reject keeps O on End"), "Header O", label);
    }

    // Case 2: End inherits on both sides; first section removes O -> NEITHER section shows O,
    // and O is removed from doc.parts in memory and after save/reopen.
    for (label, level) in [("inherit-end-remove-word", "word"), ("inherit-end-remove-char", "character")] {
        let orig = build_orig(false);
        let rev = build_rev(false, None);
        let rev_path = tmp.path(&format!("{label}-rev.docx"));
        crate::io::save_path(&rev_path, &rev).unwrap();

        let mut s = Session::new(orig);
        s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "level": level, "showIn": "new"})).unwrap();
        let cmp_path = tmp.path(&format!("{label}-cmp.docx"));
        crate::io::save_path(&cmp_path, &s.doc).unwrap();
        let pending = crate::io::open_path(&cmp_path).unwrap();

        let mut s_acc = Session::new(pending.clone());
        s_acc.run("review.acceptAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_acc.doc, &format!("{label}-acc-mem"));
        assert_eq!(s_acc.doc.sections()[0].1.headers.default, None, "{label}: in-memory first section has no header");
        assert_eq!(s_acc.doc.sections()[1].1.headers.default, None, "{label}: in-memory End has no header");
        let acc_path = tmp.path(&format!("{label}-acc.docx"));
        crate::io::save_path(&acc_path, &s_acc.doc).unwrap();
        let acc = crate::io::open_path(&acc_path).unwrap();
        assert_no_dangling_or_orphaned_hf(&acc, &format!("{label}-acc-rt"));
        assert_eq!(acc.sections()[0].1.headers.default, None, "{label}: reopened first section has no header");
        assert_eq!(acc.sections()[1].1.headers.default, None, "{label}: reopened End has no header");
        assert_part_live(&acc, acc.sections()[0].1.footers.default.expect("common footer preserved"), "Common Footer", label);

        // Reject All restores Header O on first section (and End inherits it).
        let mut s_rej = Session::new(pending);
        s_rej.run("review.rejectAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_rej.doc, &format!("{label}-rej-mem"));
        assert_part_live(&s_rej.doc, s_rej.doc.sections()[0].1.headers.default.expect("Reject restores O"), "Header O", label);
        assert_eq!(s_rej.doc.sections()[1].1.headers.default, None);
    }

    // Case 3: End inherits on both sides; first section changes header O -> N -> Accept All
    // installs N on first section AND removes obsolete O from in-memory doc.parts immediately
    // (stored HF IDs == referenced HF IDs before saving).
    {
        let orig = build_orig(false);
        let rev = build_rev(false, Some("Header N"));
        let rev_path = tmp.path("inherit-end-replace-rev.docx");
        crate::io::save_path(&rev_path, &rev).unwrap();

        let mut s = Session::new(orig);
        s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();
        let cmp_path = tmp.path("inherit-end-replace-cmp.docx");
        crate::io::save_path(&cmp_path, &s.doc).unwrap();
        let pending = crate::io::open_path(&cmp_path).unwrap();

        let mut s_acc = Session::new(pending.clone());
        s_acc.run("review.acceptAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_acc.doc, "inherit-end-replace-acc-mem");
        assert_eq!(stored_hf_ids(&s_acc.doc).len(), 2, "only Header N and Common Footer remain in memory (no orphaned Header O)");
        assert_part_live(&s_acc.doc, s_acc.doc.sections()[0].1.headers.default.expect("Header N installed"), "Header N", "replace-mem");
        assert_eq!(s_acc.doc.sections()[1].1.headers.default, None, "End inherits Header N");

        let mut s_rej = Session::new(pending);
        s_rej.run("review.rejectAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_rej.doc, "inherit-end-replace-rej-mem");
        assert_part_live(&s_rej.doc, s_rej.doc.sections()[0].1.headers.default.expect("Header O restored"), "Header O", "replace-rej");
    }

    // Case 4: Deleted Cover owns O, surviving Body inherits -> removes O, surviving End explicitly
    // shares O -> Accept All must not copy Cover's O onto Body via absorb while End keeps O.
    {
        let mut orig = Document::new();
        let h_o = add_hf(&mut orig, false, "Header O");
        orig.body = vec![
            text_para("Deleted Cover"),
            break_para(SectionProps { headers: HeaderSet { default: Some(h_o), ..Default::default() }, ..Default::default() }),
            text_para("Surviving Body"),
            break_para(SectionProps::default()),
            text_para("Surviving End"),
        ];
        orig.last_section.headers.default = Some(h_o);

        let mut rev = Document::new();
        let r_o = add_hf(&mut rev, false, "Header O");
        rev.body = vec![text_para("Surviving Body"), break_para(SectionProps::default()), text_para("Surviving End")];
        rev.last_section.headers.default = Some(r_o);
        let rev_path = tmp.path("deleted-cover-shared-end-rev.docx");
        crate::io::save_path(&rev_path, &rev).unwrap();

        let mut s = Session::new(orig);
        s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();
        let cmp_path = tmp.path("deleted-cover-shared-end-cmp.docx");
        crate::io::save_path(&cmp_path, &s.doc).unwrap();
        let pending = crate::io::open_path(&cmp_path).unwrap();

        let mut s_acc = Session::new(pending);
        s_acc.run("review.acceptAll", &json!({})).unwrap();
        assert_no_dangling_or_orphaned_hf(&s_acc.doc, "deleted-cover-shared-end-acc");
        let secs = s_acc.doc.sections();
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0].1.headers.default, None, "deleted Cover's shared header O must not resurrect onto Body");
        assert_part_live(&s_acc.doc, secs[1].1.headers.default.expect("End keeps Header O"), "Header O", "deleted-cover-end");
    }
}

/// #6276 Astra round-2 finding 6: fingerprinting a header/footer containing 200 image paragraphs
/// referencing one 64 KiB media payload (or 200 shapes referencing one large text-box story) must
/// memoize dependency digests so each distinct payload is hashed ONCE per operation (O(payload +
/// occurrences)) rather than O(occurrences × payload) (~12.5 MiB), and warm-cache fingerprints
/// must equal fresh standalone fingerprints.
#[test]
fn fingerprint_memoizes_shared_media_and_referenced_story_digests_per_operation() {
    use wordcraft_doc::para::{Float, InlineObject, ShapeKind};

    let tmp = TempTestDir::new("wc-cmp-6276-memo-media");
    const REFS: usize = 200;
    const PAYLOAD_BYTES: usize = 65_536;

    // 1. 200 image paragraphs in one gained header referencing ONE 64 KiB media key.
    let mut base = Document::new();
    let h_cover = add_hf(&mut base, false, "Cover Header");
    base.body = vec![
        text_para("Deleted Cover."),
        break_para(SectionProps { headers: HeaderSet { default: Some(h_cover), ..Default::default() }, ..Default::default() }),
        text_para("Surviving body."),
    ];

    let mut rev = Document::new();
    let mut payload = vec![0u8; PAYLOAD_BYTES];
    // Give it a valid PNG signature prefix + deterministic non-zero payload so DOCX stores it verbatim.
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(31) ^ (i >> 8)) & 0xFF) as u8;
    }
    rev.media.insert("word/media/shared64k.png".to_string(), Arc::new(payload));
    let mut img_blocks = Vec::with_capacity(REFS);
    for i in 0..REFS {
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Image {
                media: "word/media/shared64k.png".to_string(),
                w: 72.0,
                h: 36.0,
                alt: format!("img-{i}"),
                crop: [0.0; 4],
                float: Float::default(),
                ole: None,
                fx: Default::default(),
            },
            &CharProps::default(),
        )
        .unwrap();
        img_blocks.push(Arc::new(Block::Para(p)));
    }
    let h_imgs = rev.add_part(PartKind::Header, img_blocks);
    rev.body = vec![text_para("Surviving body.")];
    rev.last_section.headers.default = Some(h_imgs);

    let rev_path = tmp.path("memo-media-rev.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    // Measure bytes traversed during Compare adoption.
    crate::cmd::insert::reset_hf_fingerprint_calls();
    let mut s = Session::new(base);
    s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();
    let cmp_bytes = crate::cmd::insert::hf_fingerprint_bytes();
    assert!(
        cmp_bytes < PAYLOAD_BYTES * 2,
        "Compare adoption of 200 refs to one 64 KiB media payload must hash payload once, not 200x (traversed {cmp_bytes} bytes)"
    );

    let cmp_path = tmp.path("memo-media-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();
    assert_eq!(reopened.media.len(), 1, "exactly one shared media entry stored after DOCX round-trip");
    assert_eq!(reopened.media.values().next().unwrap().len(), PAYLOAD_BYTES);

    // Measure bytes traversed during Reject All after reopening.
    crate::cmd::insert::reset_hf_fingerprint_calls();
    let mut s_rej = Session::new(reopened);
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_bytes = crate::cmd::insert::hf_fingerprint_bytes();
    assert!(
        rej_bytes < PAYLOAD_BYTES * 2,
        "Reject All over 200 refs to one 64 KiB media payload must hash payload once, not 200x (traversed {rej_bytes} bytes)"
    );
    assert_no_dangling_or_orphaned_hf(&s_rej.doc, "memo-media-rej");
    assert_eq!(s_rej.doc.sections().len(), 2);
    assert_eq!(s_rej.doc.last_section.headers.default, None, "gained 200-image header stripped back to inherited");
    assert_part_live(&s_rej.doc, s_rej.doc.sections()[0].1.headers.default.unwrap(), "Cover Header", "memo-media-cover");

    // 2. 200 sibling shapes × 2 headers referencing ONE 64 KiB text-box story: story payload
    //    hashed ONCE (~64 KiB + per-occurrence metadata << 400 × 64 KiB = 26.2 MiB), and warm
    //    shared HfFingerprintCache agrees identically with fresh hf_part_fingerprint.
    let mut story_doc = Document::new();
    const STORY_BYTES: usize = 65_536;
    let tb_text = "TextBox64KPayload".repeat(STORY_BYTES / 17);
    let tb_id = story_doc.add_part(PartKind::TextBox, vec![text_para(&tb_text)]);
    let mut shape_blocks = Vec::with_capacity(REFS);
    for _ in 0..REFS {
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 100.0,
                h: 40.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Float::default(),
                story: Some(tb_id),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            &CharProps::default(),
        )
        .unwrap();
        shape_blocks.push(Arc::new(Block::Para(p)));
    }
    let h_shapes_1 = story_doc.add_part(PartKind::Header, shape_blocks.clone());
    let h_shapes_2 = story_doc.add_part(PartKind::Header, shape_blocks);

    crate::cmd::insert::reset_hf_fingerprint_calls();
    let mut shared_cache = crate::cmd::insert::HfFingerprintCache::default();
    let fp1_warm = shared_cache.part(&story_doc, h_shapes_1).unwrap();
    let fp2_warm = shared_cache.part(&story_doc, h_shapes_2).unwrap();
    let story_bytes_traversed = crate::cmd::insert::hf_fingerprint_bytes();
    assert!(
        story_bytes_traversed < STORY_BYTES * 2,
        "200 sibling shapes × 2 headers referencing one 64 KiB story must hash story once (traversed {story_bytes_traversed} bytes)"
    );
    assert_eq!(fp1_warm, fp2_warm);
    assert_eq!(
        fp1_warm,
        crate::cmd::insert::hf_part_fingerprint(&story_doc, h_shapes_1).unwrap(),
        "warm shared cache fingerprint must match fresh standalone fingerprint"
    );
    assert_eq!(
        fp2_warm,
        crate::cmd::insert::hf_part_fingerprint(&story_doc, h_shapes_2).unwrap(),
        "second warm cached part must match fresh standalone fingerprint"
    );
}
