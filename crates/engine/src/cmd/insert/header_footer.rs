use super::{
    Align, Block, Border, Borders, CharProps, CmdError, CmdResult, InlineObject, Paragraph, PartKind, Selection, Session, StoryRef, Table, Value,
    json, p, para_block,
};

/// The header (or footer) of the caret's section in the slot the caret's page uses (first page,
/// even page or the default), made when there is none: with Different First Page on, a header
/// inserted on page 1 is the one page 1 shows (#2826).
pub(super) fn hf_part(s: &mut Session, header: bool) -> u32 {
    let block = crate::cmd::page::section_end_of_focus(s);
    let layout = s.layout();
    let page = if s.sel.focus.story == StoryRef::Body { layout.page_of(&s.sel.focus) } else { Some(s.page_hint) };
    let slot = page.and_then(|pg| layout.pages.get(pg)).map(|pg| pg.hf_slot).unwrap_or_default();
    fn slot_of(slot: wordcraft_layout::HfSlot, set: &mut wordcraft_doc::section::HeaderSet) -> &mut Option<u32> {
        match slot {
            wordcraft_layout::HfSlot::First => &mut set.first,
            wordcraft_layout::HfSlot::Even => &mut set.even,
            wordcraft_layout::HfSlot::Default => &mut set.default,
        }
    }
    let mut sect = s.doc.section_mut(block).clone();
    let existing = *slot_of(slot, if header { &mut sect.headers } else { &mut sect.footers });
    if let Some(id) = existing.filter(|id| s.doc.parts.contains_key(id)) {
        return id;
    }
    let style = if header { "Header" } else { "Footer" };
    let id = s.doc.add_part(if header { PartKind::Header } else { PartKind::Footer }, vec![para_block(Paragraph::new().styled(style))]);
    let sect = s.doc.section_mut(block);
    *slot_of(slot, if header { &mut sect.headers } else { &mut sect.footers }) = Some(id);
    id
}

/// Three independently editable cells spanning the section's text width.
fn three_column_hf(s: &Session, style: &str) -> wordcraft_doc::Blocks {
    let block = s.sel.focus.path.0.first().copied().unwrap_or(0) as usize;
    // The section `section_mut` would pick, read without making anything unique.
    let sections = s.doc.sections();
    let own = sections.iter().position(|(end, _)| block <= *end).filter(|i| i + 1 < sections.len()).and_then(|i| sections.get(i));
    let width = own.map_or_else(|| s.doc.last_section.text_width(), |(_, sec)| sec.text_width());
    let mut table = Table::new(1, 3, width);
    table.props.style = Some("TableNormal".into());
    table.props.width = Some(width);
    table.props.fixed = true;
    // Explicit nil borders also override borders inherited from the document's table style.
    table.props.borders = Some(Borders::all(Border::default()));
    for row in &mut table.rows {
        for (cell, align) in row.cells.iter_mut().zip([Align::Left, Align::Center, Align::Right]) {
            let mut para = Paragraph::new().styled(style);
            para.props.align = Some(align);
            cell.blocks = vec![para_block(para)];
        }
    }
    // Keep a trailing paragraph so the story can also be edited after the table.
    vec![std::sync::Arc::new(Block::Table(table)), para_block(Paragraph::new().styled(style))]
}

pub(super) fn header_footer(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let before = s.doc.parts.len();
    let id = hf_part(s, header);
    let created = s.doc.parts.len() > before;
    let style = if header { "Header" } else { "Footer" };
    let mut edited = created;
    if let Some(text) = p::str(v, "text") {
        let blocks = text.split('\n').map(|l| para_block(Paragraph::with_text(l, CharProps::default()).styled(style))).collect();
        s.doc.set_story(StoryRef::Part(id), blocks)?;
        edited = true;
    } else if p::str(v, "preset") == Some("blankThree") {
        let blocks = three_column_hf(s, style);
        s.doc.set_story(StoryRef::Part(id), blocks)?;
        edited = true;
    } else if let Some(preset) = p::str(v, "preset") {
        let mut para = Paragraph::new().styled(style);
        match preset {
            "title" => {
                para.insert_text(0, if s.doc.core.title.is_empty() { "[Document title]" } else { &s.doc.core.title }, &CharProps::default())?;
                para.props.align = Some(Align::Center);
            }
            "pageNumber" => {
                para.props.align = Some(Align::Center);
                para.insert_object(
                    0,
                    InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() },
                    &CharProps::default(),
                )?;
            }
            _ => {
                para.insert_text(0, "[Type here]", &CharProps::default())?;
            }
        }
        s.doc.set_story(StoryRef::Part(id), vec![para_block(para)])?;
        edited = true;
    }
    if edited {
        invalidate_compare_hf_for_part(&mut s.doc, id);
    }
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}

pub(super) fn edit_hf(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let mut page = p::u64(v, "page").map(|page| usize::try_from(page).unwrap_or(usize::MAX));
    if page.is_none() && s.sel.focus.story == StoryRef::Body {
        // The caret's page: with Different First Page on, page 1 edits its own header (#2826).
        let focus = s.sel.focus.clone();
        page = s.layout().page_of(&focus);
    }
    let shown = match page {
        Some(page) => shown_hf(s, page, header)?,
        None => {
            // The caret's section's own, else the one it is linked to from a section before it, as
            // layout shows it (#3639): editing that one keeps the link.
            let section = crate::cmd::page::hf_section_of_focus(s);
            let sections = s.doc.sections();
            let set = sections.iter().take(section + 1).rev().find_map(|(_, sp)| if header { sp.headers.default } else { sp.footers.default });
            set.filter(|id| s.doc.parts.contains_key(id))
        }
    };
    let Some(id) = shown else {
        // None yet: made by the mutating command, so it is an undo step and protection applies.
        let cmd = if header { "insert.createHeader" } else { "insert.createFooter" };
        let params = page.map_or_else(|| json!({}), |page| json!({ "page": page }));
        return s.run(cmd, &params);
    };
    if let Some(page) = page {
        s.page_hint = page;
    }
    s.touch();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}

/// Remove the first-page variant while it is being edited, keeping the other page variants.
pub(super) fn remove_first_hf(s: &mut Session, header: bool) -> Result<bool, CmdError> {
    let StoryRef::Part(story) = s.sel.focus.story else { return Ok(false) };
    let page = s.page_hint;
    let layout = s.layout();
    let Some(page) = layout.pages.get(page) else { return Ok(false) };
    let shown = if header { page.header_story } else { page.footer_story };
    if page.hf_slot != wordcraft_layout::HfSlot::First || shown != Some(story) {
        return Ok(false);
    }
    let index = page.section;
    let sections = s.doc.sections();
    let Some(&(end, _)) = sections.get(index) else { return Ok(false) };
    let last = index + 1 == sections.len();
    let inherits_first = sections[..index].iter().any(|(_, sec)| if header { sec.headers.first.is_some() } else { sec.footers.first.is_some() });
    // An absent slot would show the previous section's first-page story again.
    let replacement = if inherits_first {
        let (kind, style) = if header { (PartKind::Header, "Header") } else { (PartKind::Footer, "Footer") };
        Some(s.doc.try_add_part(kind, vec![para_block(Paragraph::new().styled(style))])?)
    } else {
        None
    };
    let section = if last { &mut s.doc.last_section } else { s.doc.section_mut(end) };
    let set = if header { &mut section.headers } else { &mut section.footers };
    set.first = replacement;
    let first_slot = if header { 1u8 } else { 4u8 };
    invalidate_compare_hf_slot(&mut s.doc, if last { None } else { Some(index) }, first_slot);
    s.sel = s.hf_return.take().unwrap_or_else(|| Selection::caret(s.doc.start_of(StoryRef::Body)));
    Ok(true)
}

/// The header (or footer) page `page` shows, if any; an error for a page that isn't there.
fn shown_hf(s: &mut Session, page: usize, header: bool) -> Result<Option<u32>, CmdError> {
    let layout = s.layout();
    let pg = layout.pages.get(page).ok_or_else(|| CmdError::Params(format!("no page {page}")))?;
    let shown = if header { pg.header_story } else { pg.footer_story };
    Ok(shown.filter(|id| s.doc.parts.contains_key(id)))
}

pub(super) fn create_hf(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let id = match p::u64(v, "page") {
        Some(page) => {
            let page = usize::try_from(page).unwrap_or(usize::MAX);
            s.page_hint = page;
            page_hf_part(s, page, header)?
        }
        None => {
            let before = s.doc.parts.len();
            let id = hf_part(s, header);
            if s.doc.parts.len() > before {
                s.new_header_parts.push(id);
                invalidate_compare_hf_for_part(&mut s.doc, id);
            }
            id
        }
    };
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}

/// The header (or footer) page `page` shows; when it shows none, a new empty one in the slot the
/// page uses (first page, even page or the default), as Word creates on a double-click in the
/// empty header area (#960). It goes in the first section: sections link to the previous one by
/// default, so as in Word it shows on every page that uses that slot and has none of its own.
fn page_hf_part(s: &mut Session, page: usize, header: bool) -> Result<u32, CmdError> {
    if let Some(id) = shown_hf(s, page, header)? {
        return Ok(id);
    }
    let layout = s.layout();
    let slot = layout.pages.get(page).map(|pg| pg.hf_slot).unwrap_or_default();
    // The page shows none, so no section up to its own has this slot: the first section's is
    // inherited all the way to it.
    let block = s.doc.sections().first().map(|(end, _)| *end).unwrap_or(0);
    let style = if header { "Header" } else { "Footer" };
    let id = s.doc.add_part(if header { PartKind::Header } else { PartKind::Footer }, vec![para_block(Paragraph::new().styled(style))]);
    let sect = s.doc.section_mut(block);
    let set = if header { &mut sect.headers } else { &mut sect.footers };
    match slot {
        wordcraft_layout::HfSlot::First => set.first = Some(id),
        wordcraft_layout::HfSlot::Even => set.even = Some(id),
        wordcraft_layout::HfSlot::Default => set.default = Some(id),
    }
    s.new_header_parts.push(id);
    Ok(id)
}

/// The headers/footers made by `insert.createHeader`/`insert.createFooter` that are still empty
/// (one empty paragraph). The list keeps them after they are taken away, so one an undo brings
/// back is taken away again on the next close.
pub(super) fn new_empty_headers(s: &Session) -> Vec<u32> {
    s.new_header_parts
        .iter()
        .copied()
        .filter(|id| {
            s.doc.parts.get(id).is_some_and(|part| {
                matches!(part.kind, PartKind::Header | PartKind::Footer)
                    && part.blocks.len() == 1
                    && part.blocks.first().is_some_and(|b| matches!(&**b, Block::Para(p) if p.text.is_empty() && p.objects.is_empty()))
            })
        })
        .collect()
}

/// The document as saved: without the headers/footers just made and still empty, so an unwritten
/// one is never saved (`None` when there are none, to save the document as it is).
pub(crate) fn saved_copy(s: &Session) -> Option<wordcraft_doc::Document> {
    let ids = new_empty_headers(s);
    if ids.is_empty() {
        return None;
    }
    let mut doc = s.doc.clone();
    strip_headers(&mut doc, &ids).then_some(doc)
}

/// Takes headers/footers `ids` out of the document and every section that refers to them;
/// whether anything was taken away.
pub(crate) fn strip_headers(doc: &mut wordcraft_doc::Document, ids: &[u32]) -> bool {
    if ids.is_empty() {
        return false;
    }
    let id_set: std::collections::HashSet<u32> = ids.iter().copied().collect();
    let has_any = |sec: &wordcraft_doc::section::SectionProps| -> bool {
        [sec.headers.default, sec.headers.first, sec.headers.even, sec.footers.default, sec.footers.first, sec.footers.even]
            .into_iter()
            .flatten()
            .any(|id| id_set.contains(&id))
    };
    let clear = |set: &mut wordcraft_doc::section::HeaderSet| -> bool {
        let mut changed = false;
        for slot in [&mut set.default, &mut set.first, &mut set.even] {
            if slot.is_some_and(|id| id_set.contains(&id)) {
                *slot = None;
                changed = true;
            }
        }
        changed
    };
    clear(&mut doc.last_section.headers);
    clear(&mut doc.last_section.footers);
    for path in doc.para_paths(StoryRef::Body) {
        if doc.para(StoryRef::Body, &path).and_then(|p| p.section.as_deref()).is_some_and(has_any)
            && let Ok(p) = doc.para_mut(StoryRef::Body, &path)
            && let Some(sec) = p.section.as_mut()
        {
            let headers_changed = clear(&mut sec.headers);
            let footers_changed = clear(&mut sec.footers);
            if headers_changed || footers_changed {
                p.touch();
            }
        }
    }
    let mut any = false;
    for id in &id_set {
        any |= doc.parts.remove(id).is_some();
    }
    any
}

/// Custom XML part storing Compare's section header/footer slot evidence (#6276):
/// - which `doc.last_section` slots (`0..6`) Compare marked for removal on Accept All when the
///   original final section was deleted (with revision key and obsolete-part content fingerprint);
/// - which section slots (`sec: Option<usize>`, `slot: 0..6`) Compare explicitly populated with a
///   wholly-inserted header/footer part (so Reject All strips only Compare-created slots while
///   resolving ordinary tracked insertions in pre-existing explicit headers in place).
///
/// Stored via `Document::passthrough` (the same OPC customXml mechanism used by `fit_state`) so it
/// survives DOCX round-trip without adding model fields or touching unrelated user metadata, and
/// cleared when Accept All / Reject All resolves the document.
const COMPARE_HF_PART: &str = "customxml/wordcraft_compare_final_hf.xml";
const COMPARE_HF_EMBEDDED: &str = "wordcraft:embedded.parts";
const COMPARE_HF_ROOTS: &str = "wordcraft:customXml.roots";
const COMPARE_HF_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml";
const COMPARE_HF_KIND: &str = "wordcraft-compare-hf-v3";
const COMPARE_HF_TAG: &str = "wordcraftCompareFinalHf";
const COMPARE_HF_OPEN: &str =
    r#"<?xml version="1.0" encoding="UTF-8"?><wordcraftCompareFinalHf xmlns="urn:wordcraft:compare" kind="wordcraft-compare-hf-v3">"#;
const COMPARE_HF_CLOSE: &str = "</wordcraftCompareFinalHf>";

/// One section header/footer slot (`sec`: `Some(break_ordinal)` for a deleted non-final break, or
/// `None` for `doc.last_section`; `slot`: `0..6`) Compare marked for removal on Accept All.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemovedHfSlot {
    pub sec: Option<usize>,
    pub slot: u8,
    pub author: std::sync::Arc<str>,
    pub date: std::sync::Arc<str>,
    pub fingerprint: u64,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// One section header/footer slot (`sec`: `Some(break_ordinal)` or `None` for `doc.last_section`,
/// `slot`: `0..6`) explicitly populated by Compare with a wholly-inserted part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InsertedHfSlot {
    pub sec: Option<usize>,
    pub slot: u8,
    pub author: std::sync::Arc<str>,
    pub date: std::sync::Arc<str>,
    pub fingerprint: u64,
    /// `true` when Compare staged this gained final slot on a trailing deleted break because
    /// `doc.last_section` still held an obsolete deleted reference.
    pub staged_on_deleted_break: bool,
    /// Count of distinct non-Compare parts earlier in document order at Compare time carrying the
    /// same `(slot, author, date, fingerprint)` — protects coincidental native twins if break
    /// ordinals shift after structural edits.
    pub native_before: usize,
    /// Count of distinct non-Compare parts later in document order at Compare time carrying the
    /// same `(slot, author, date, fingerprint)`.
    pub native_after: usize,
    /// Count of distinct Compare-inserted parts earlier in document order (by first appearance)
    /// carrying the same `(slot, author, date, fingerprint)`; also groups carriers sharing one
    /// Compare-inserted part.
    pub compare_before: usize,
    /// Count of distinct Compare-inserted parts later in document order (by first appearance)
    /// carrying the same `(slot, author, date, fingerprint)`.
    pub compare_after: usize,
}

/// Exact Compare-emitted synthetic empty inline-section separator paragraph immediately before a
/// table, identified by its top-level body block index, revision key, break placement, and
/// surrounding block fingerprints so Reject All removes only Compare's specific synthetic carrier
/// without colliding with native empty-paragraph groups sharing the same author and second.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompareSepCarrier {
    pub block_idx: usize,
    pub author: std::sync::Arc<str>,
    pub date: std::sync::Arc<str>,
    pub sep_has_section: bool,
    pub prev_fp: u64,
    pub table_fp: u64,
}

/// Persisted Compare header/footer slot-evidence state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CompareHfState {
    pub removed: Vec<RemovedHfSlot>,
    pub inserted: Vec<InsertedHfSlot>,
    pub sep_carriers: Vec<CompareSepCarrier>,
}

/// Compact wire format for [`CompareHfState`]: interns `(author, date)` revision keys and
/// content fingerprints so multi-thousand-section comparisons never repeat author labels per entry.
#[derive(serde::Serialize, serde::Deserialize)]
struct WireCompareHfState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    revs: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fps: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed: Vec<WireRemovedHfSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inserted: Vec<WireInsertedHfSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sep_carriers: Vec<WireCompareSepCarrier>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WireCompareSepCarrier {
    b: usize,
    r: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    s: bool,
    pf: usize,
    tf: usize,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WireRemovedHfSlot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s: Option<usize>,
    l: u8,
    r: usize,
    f: usize,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WireInsertedHfSlot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s: Option<usize>,
    l: u8,
    r: usize,
    f: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    d: bool,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    nb: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    na: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    cb: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    ca: usize,
}

impl CompareHfState {
    pub(crate) fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.inserted.is_empty() && self.sep_carriers.is_empty()
    }
}

const FNV1A_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

#[inline]
fn fnv1a_step(h: &mut u64, b: u8) {
    *h ^= u64::from(b);
    *h = h.wrapping_mul(0x1000_0000_01b3);
}

fn fnv1a_byte(h: &mut u64, b: u8) {
    #[cfg(test)]
    HF_FINGERPRINT_BYTES.with(|c| c.set(c.get().saturating_add(1)));
    fnv1a_step(h, b);
}

fn fnv1a_bytes(h: &mut u64, bytes: &[u8]) {
    #[cfg(test)]
    HF_FINGERPRINT_BYTES.with(|c| c.set(c.get().saturating_add(bytes.len())));
    for &b in bytes {
        fnv1a_step(h, b);
    }
}

fn fnv1a_u64(h: &mut u64, v: u64) {
    fnv1a_bytes(h, &v.to_le_bytes());
}

fn fnv1a_str(h: &mut u64, s: &str) {
    fnv1a_u64(h, s.len() as u64);
    fnv1a_bytes(h, s.as_bytes());
}

fn fnv1a_pt_as_emu(h: &mut u64, pt: f32) {
    let emu = if pt.is_finite() { (f64::from(pt) * 12_700.0).round() as i64 } else { 0 };
    fnv1a_u64(h, emu as u64);
}

/// Per-operation memoization cache for header/footer and block fingerprinting: caches top-level
/// part fingerprints alongside independent digests of distinct media payloads, embedded
/// passthrough parts, and referenced stories so repeated occurrences hash each dependency once.
#[derive(Default)]
pub(crate) struct HfFingerprintCache {
    parts: std::collections::HashMap<u32, Option<u64>>,
    media: std::collections::HashMap<String, u64>,
    passthrough: std::collections::HashMap<String, u64>,
    stories: std::collections::HashMap<(u32, usize), u64>,
}

impl HfFingerprintCache {
    fn media_digest(&mut self, doc: &wordcraft_doc::Document, key: &str) -> u64 {
        if let Some(&digest) = self.media.get(key) {
            return digest;
        }
        let mut mh = FNV1A_OFFSET;
        if let Some(bytes) = doc.media.get(key) {
            fnv1a_byte(&mut mh, 1);
            fnv1a_u64(&mut mh, bytes.len() as u64);
            fnv1a_bytes(&mut mh, bytes);
        } else {
            fnv1a_byte(&mut mh, 0);
            fnv1a_str(&mut mh, key);
        }
        self.media.insert(key.to_string(), mh);
        mh
    }

    fn passthrough_digest(&mut self, doc: &wordcraft_doc::Document, target: &str) -> u64 {
        if let Some(&digest) = self.passthrough.get(target) {
            return digest;
        }
        let mut ph = FNV1A_OFFSET;
        if let Some(bytes) = doc.passthrough.get(target) {
            fnv1a_byte(&mut ph, 1);
            fnv1a_u64(&mut ph, bytes.len() as u64);
            fnv1a_bytes(&mut ph, bytes);
        } else {
            fnv1a_byte(&mut ph, 0);
            fnv1a_str(&mut ph, target);
        }
        self.passthrough.insert(target.to_string(), ph);
        ph
    }

    /// Deterministic FNV-1a 64-bit fingerprint of a header/footer part, memoized by part ID and
    /// sharing dependency digests across calls within this cache.
    pub(crate) fn part(&mut self, doc: &wordcraft_doc::Document, part_id: u32) -> Option<u64> {
        if let Some(&cached) = self.parts.get(&part_id) {
            return cached;
        }
        let Some(part) = doc.parts.get(&part_id) else {
            self.parts.insert(part_id, None);
            return None;
        };
        #[cfg(test)]
        HF_FINGERPRINT_CALLS.with(|c| c.set(c.get().saturating_add(1)));
        let mut h = FNV1A_OFFSET;
        let kind_tag = match part.kind {
            PartKind::Header => 1u8,
            PartKind::Footer => 2u8,
            _ => 0u8,
        };
        fnv1a_byte(&mut h, kind_tag);
        let mut active_stories = vec![part_id];
        let mut hit_cycle = false;
        fnv1a_blocks(&mut h, doc, &part.blocks, 0, &mut active_stories, self, &mut hit_cycle);
        self.parts.insert(part_id, Some(h));
        Some(h)
    }

    /// Deterministic FNV-1a 64-bit fingerprint of a single body block, sharing dependency digests.
    pub(crate) fn block(&mut self, doc: &wordcraft_doc::Document, blk: &std::sync::Arc<Block>) -> u64 {
        let mut h = FNV1A_OFFSET;
        let mut active_stories = Vec::new();
        let mut hit_cycle = false;
        fnv1a_blocks(&mut h, doc, std::slice::from_ref(blk), 0, &mut active_stories, self, &mut hit_cycle);
        h
    }
}

fn fnv1a_media(h: &mut u64, doc: &wordcraft_doc::Document, key: &str, cache: &mut HfFingerprintCache) {
    let digest = cache.media_digest(doc, key);
    fnv1a_u64(h, digest);
}

fn fnv1a_embedded(h: &mut u64, doc: &wordcraft_doc::Document, emb: &wordcraft_doc::graphic::Embedded, cache: &mut HfFingerprintCache) {
    fnv1a_str(h, &emb.xml);
    fnv1a_u64(h, emb.refs.len() as u64);
    for r in &emb.refs {
        fnv1a_str(h, &r.kind);
        fnv1a_byte(h, u8::from(r.external));
        if r.external {
            fnv1a_str(h, &r.target);
        } else {
            let digest = cache.passthrough_digest(doc, &r.target);
            fnv1a_u64(h, digest);
        }
    }
}

const MAX_FINGERPRINT_STORY_DEPTH: usize = 8;

fn fnv1a_referenced_story(
    h: &mut u64,
    doc: &wordcraft_doc::Document,
    story_id: u32,
    active_stories: &mut Vec<u32>,
    cache: &mut HfFingerprintCache,
    hit_cycle: &mut bool,
) {
    if let Some(rel_depth) = active_stories.iter().rev().position(|&id| id == story_id) {
        *hit_cycle = true;
        fnv1a_byte(h, 1);
        fnv1a_u64(h, rel_depth as u64);
        return;
    }
    if active_stories.len() >= MAX_FINGERPRINT_STORY_DEPTH {
        fnv1a_byte(h, 2);
        return;
    }
    let Some(part) = doc.parts.get(&story_id) else {
        fnv1a_byte(h, 0);
        return;
    };
    let remaining_depth = MAX_FINGERPRINT_STORY_DEPTH.saturating_sub(active_stories.len());
    if let Some(&digest) = cache.stories.get(&(story_id, remaining_depth)) {
        fnv1a_byte(h, 3);
        fnv1a_u64(h, digest);
        return;
    }
    let mut sh = FNV1A_OFFSET;
    let mut child_cycle = false;
    active_stories.push(story_id);
    fnv1a_blocks(&mut sh, doc, &part.blocks, 0, active_stories, cache, &mut child_cycle);
    active_stories.pop();
    if !child_cycle {
        cache.stories.insert((story_id, remaining_depth), sh);
    }
    *hit_cycle |= child_cycle;
    fnv1a_byte(h, 3);
    fnv1a_u64(h, sh);
}

fn fnv1a_inline_object(
    h: &mut u64,
    doc: &wordcraft_doc::Document,
    obj: &InlineObject,
    active_stories: &mut Vec<u32>,
    cache: &mut HfFingerprintCache,
    hit_cycle: &mut bool,
) {
    match obj {
        InlineObject::Field { instr, result, locked, dirty, form, .. } => {
            // `code` is a view-only toggle never written to DOCX; omit it so the fingerprint is
            // invariant across save/reopen while distinguishing distinct instructions/results.
            fnv1a_byte(h, 1);
            fnv1a_str(h, instr.trim());
            fnv1a_str(h, result);
            fnv1a_byte(h, u8::from(*locked) | (u8::from(*dirty) << 1));
            fnv1a_str(h, form);
        }
        InlineObject::FieldStart { instr, locked, dirty } => {
            fnv1a_byte(h, 2);
            fnv1a_str(h, instr.trim());
            fnv1a_byte(h, u8::from(*locked) | (u8::from(*dirty) << 1));
        }
        InlineObject::FieldEnd => {
            fnv1a_byte(h, 3);
        }
        InlineObject::Image { media, w, h: height, alt, crop, ole, .. } => {
            fnv1a_byte(h, 4);
            fnv1a_media(h, doc, media, cache);
            fnv1a_pt_as_emu(h, *w);
            fnv1a_pt_as_emu(h, *height);
            fnv1a_str(h, alt);
            for &c in crop {
                let q = if c.is_finite() { (f64::from(c) * 100_000.0).round() as i64 } else { 0 };
                fnv1a_u64(h, q as u64);
            }
            match ole {
                Some(emb) => {
                    fnv1a_byte(h, 1);
                    fnv1a_embedded(h, doc, emb, cache);
                }
                None => fnv1a_byte(h, 0),
            }
        }
        InlineObject::Graphic { w, h: height, alt, graphic, .. } => {
            fnv1a_byte(h, 5);
            fnv1a_pt_as_emu(h, *w);
            fnv1a_pt_as_emu(h, *height);
            fnv1a_str(h, alt);
            if let Ok(kind_json) = serde_json::to_string(&graphic.kind) {
                fnv1a_str(h, &kind_json);
            }
            fnv1a_u64(h, graphic.items.len() as u64);
            match &graphic.source {
                Some(emb) => {
                    fnv1a_byte(h, 1);
                    fnv1a_embedded(h, doc, emb, cache);
                }
                None => fnv1a_byte(h, 0),
            }
            if let Some(chart) = &graphic.chart
                && let Ok(json) = serde_json::to_string(chart)
            {
                fnv1a_byte(h, 1);
                fnv1a_str(h, &json);
            } else {
                fnv1a_byte(h, 0);
            }
            if let Some(sa) = &graphic.smart_art
                && let Ok(json) = serde_json::to_string(sa)
            {
                fnv1a_byte(h, 1);
                fnv1a_str(h, &json);
            } else {
                fnv1a_byte(h, 0);
            }
        }
        InlineObject::Shape { kind, w, h: height, story, freeform, .. } => {
            fnv1a_byte(h, 6);
            if let Ok(kind_json) = serde_json::to_string(kind) {
                fnv1a_str(h, &kind_json);
            }
            fnv1a_pt_as_emu(h, *w);
            fnv1a_pt_as_emu(h, *height);
            fnv1a_byte(h, u8::from(freeform.is_some()));
            match *story {
                Some(sid) => {
                    fnv1a_byte(h, 1);
                    fnv1a_referenced_story(h, doc, sid, active_stories, cache, hit_cycle);
                }
                None => fnv1a_byte(h, 0),
            }
        }
        InlineObject::Group { w, h: height, children, .. } => {
            fnv1a_byte(h, 7);
            fnv1a_pt_as_emu(h, *w);
            fnv1a_pt_as_emu(h, *height);
            fnv1a_u64(h, children.len() as u64);
            for child in children {
                fnv1a_inline_object(h, doc, &child.obj, active_stories, cache, hit_cycle);
            }
        }
        InlineObject::ControlStart { control } => {
            fnv1a_byte(h, 8);
            fnv1a_str(h, control.kind.name());
            fnv1a_str(h, &control.tag);
            fnv1a_str(h, &control.title);
            fnv1a_str(h, control.lock.ooxml().unwrap_or_default());
        }
        InlineObject::ControlEnd => {
            fnv1a_byte(h, 9);
        }
        InlineObject::NoteRef { kind, id, custom } => {
            fnv1a_byte(h, 10);
            fnv1a_byte(
                h,
                match kind {
                    wordcraft_doc::para::NoteKind::Footnote => 1,
                    wordcraft_doc::para::NoteKind::Endnote => 2,
                },
            );
            fnv1a_str(h, custom);
            fnv1a_referenced_story(h, doc, *id, active_stories, cache, hit_cycle);
        }
        InlineObject::BookmarkStart { name } => {
            fnv1a_byte(h, 11);
            fnv1a_str(h, name);
        }
        InlineObject::BookmarkEnd { name } => {
            fnv1a_byte(h, 12);
            fnv1a_str(h, name);
        }
        InlineObject::CommentStart { .. } => {
            fnv1a_byte(h, 13);
        }
        InlineObject::CommentEnd { .. } => {
            fnv1a_byte(h, 14);
        }
        InlineObject::PermStart { group, editor, .. } => {
            fnv1a_byte(h, 15);
            fnv1a_str(h, group);
            fnv1a_str(h, editor);
        }
        InlineObject::PermEnd { .. } => {
            fnv1a_byte(h, 16);
        }
        InlineObject::Equation { linear, display, math } => {
            fnv1a_byte(h, 17);
            fnv1a_str(h, linear);
            fnv1a_byte(h, u8::from(*display));
            if !math.is_empty()
                && let Ok(json) = serde_json::to_string(math)
            {
                fnv1a_byte(h, 1);
                fnv1a_str(h, &json);
            } else {
                fnv1a_byte(h, 0);
            }
        }
        InlineObject::Ruby { base, ruby, align, lang, .. } => {
            fnv1a_byte(h, 18);
            fnv1a_str(h, base);
            fnv1a_str(h, ruby);
            if let Ok(align_json) = serde_json::to_string(align) {
                fnv1a_str(h, &align_json);
            }
            fnv1a_str(h, lang);
        }
        InlineObject::PositionalTab { align, relative_to, leader } => {
            fnv1a_byte(h, 19);
            fnv1a_str(h, align.ooxml());
            fnv1a_byte(
                h,
                match relative_to {
                    wordcraft_doc::para::PTabBase::Margin => 1,
                    wordcraft_doc::para::PTabBase::Indent => 2,
                },
            );
            if let Ok(leader_json) = serde_json::to_string(leader) {
                fnv1a_str(h, &leader_json);
            }
        }
        InlineObject::Opaque { format, xml, text } => {
            fnv1a_byte(h, 20);
            fnv1a_str(h, format);
            fnv1a_str(h, xml);
            fnv1a_str(h, text);
        }
    }
}

fn fnv1a_blocks(
    h: &mut u64,
    doc: &wordcraft_doc::Document,
    blocks: &[std::sync::Arc<Block>],
    depth: usize,
    active_stories: &mut Vec<u32>,
    cache: &mut HfFingerprintCache,
    hit_cycle: &mut bool,
) {
    fnv1a_u64(h, blocks.len() as u64);
    for blk in blocks {
        match &**blk {
            Block::Para(p) => {
                fnv1a_byte(h, 1);
                let mark_flags = u8::from(p.mark.ins.is_some()) | (u8::from(p.mark.del.is_some()) << 1);
                fnv1a_byte(h, mark_flags);
                fnv1a_u64(h, p.objects.len() as u64);
                for obj in &p.objects {
                    fnv1a_inline_object(h, doc, obj, active_stories, cache, hit_cycle);
                }
                let mut prev_state: Option<(u8, Option<&str>)> = None;
                for (range, cp) in p.run_ranges() {
                    let slice = p.text.get(range).unwrap_or_default();
                    if slice.is_empty() {
                        continue;
                    }
                    let flags = u8::from(cp.ins.is_some()) | (u8::from(cp.del.is_some()) << 1);
                    let link = cp.link.as_deref().filter(|l| !l.is_empty());
                    if prev_state != Some((flags, link)) {
                        fnv1a_byte(h, 0xFF);
                        fnv1a_byte(h, flags);
                        match link {
                            Some(url) => {
                                fnv1a_byte(h, 1);
                                fnv1a_str(h, url);
                            }
                            None => fnv1a_byte(h, 0),
                        }
                        prev_state = Some((flags, link));
                    }
                    fnv1a_bytes(h, slice.as_bytes());
                }
                fnv1a_byte(h, 0xFE);
            }
            Block::Table(t) if depth < wordcraft_doc::table::MAX_TABLE_DEPTH => {
                fnv1a_byte(h, 2);
                fnv1a_u64(h, t.rows.len() as u64);
                for row in &t.rows {
                    fnv1a_u64(h, row.cells.len() as u64);
                    for cell in &row.cells {
                        if let Some(pic) = &cell.props.picture {
                            fnv1a_byte(h, 1);
                            fnv1a_media(h, doc, &pic.media, cache);
                        } else {
                            fnv1a_byte(h, 0);
                        }
                        fnv1a_blocks(h, doc, &cell.blocks, depth.saturating_add(1), active_stories, cache, hit_cycle);
                    }
                }
            }
            Block::Table(_) => {
                fnv1a_byte(h, 3);
            }
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static HF_FINGERPRINT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static HF_FINGERPRINT_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_hf_fingerprint_calls() {
    HF_FINGERPRINT_CALLS.with(|c| c.set(0));
    HF_FINGERPRINT_BYTES.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn hf_fingerprint_calls() -> usize {
    HF_FINGERPRINT_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn hf_fingerprint_bytes() -> usize {
    HF_FINGERPRINT_BYTES.with(std::cell::Cell::get)
}

/// Deterministic FNV-1a 64-bit fingerprint of a header/footer part's full story content — text,
/// tracked-change flags, link targets, inline objects (fields, pictures, shapes, groups,
/// equations, controls, opaque objects…), and referenced media bytes / text-box stories —
/// invariant across DOCX save/reopen (where part IDs, media keys, and revision indices can be
/// renumbered). Memoizes dependency digests within the call so repeated references to the same
/// media or story payload hash it once.
#[cfg(test)]
pub(crate) fn hf_part_fingerprint(doc: &wordcraft_doc::Document, part_id: u32) -> Option<u64> {
    HfFingerprintCache::default().part(doc, part_id)
}

/// Verifies that `body[entry.block_idx]` is still the exact Compare-emitted synthetic pre-table
/// inline-section separator captured in `entry`.
pub(crate) fn verify_compare_sep_carrier(
    doc: &wordcraft_doc::Document,
    body: &[std::sync::Arc<Block>],
    entry: &CompareSepCarrier,
    fp_cache: &mut HfFingerprintCache,
) -> bool {
    let Some(prev_idx) = entry.block_idx.checked_sub(1) else { return false };
    let (Some(prev), Some(sep), Some(next)) = (body.get(prev_idx), body.get(entry.block_idx), body.get(entry.block_idx.saturating_add(1))) else {
        return false;
    };
    let (Block::Para(prev_p), Block::Para(sep_p), Block::Table(_)) = (&**prev, &**sep, &**next) else {
        return false;
    };
    if !sep_p.is_empty() || sep_p.section.is_some() != entry.sep_has_section || (sep_p.section.is_none() && prev_p.section.is_none()) {
        return false;
    }
    let (Some(del_id), Some(ins_id)) = (prev_p.mark.del, sep_p.mark.ins) else {
        return false;
    };
    let expected = (std::sync::Arc::clone(&entry.author), std::sync::Arc::clone(&entry.date));
    compare_rev_key(doc, del_id) == expected
        && compare_rev_key(doc, ins_id) == expected
        && fp_cache.block(doc, prev) == entry.prev_fp
        && fp_cache.block(doc, next) == entry.table_fp
}

fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or_default());
        let after = rest.get(amp..).unwrap_or_default();
        if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else {
            out.push('&');
            rest = after.get(1..).unwrap_or_default();
        }
    }
    out.push_str(rest);
    out
}

fn append_manifest_line(doc: &mut wordcraft_doc::Document, key: &str, line: &str) {
    let updated = match doc.passthrough.get(key) {
        Some(existing) => {
            let mut text = String::from_utf8_lossy(existing).into_owned();
            if text.lines().any(|l| l.split('\t').any(|f| f.eq_ignore_ascii_case(COMPARE_HF_PART))) {
                return;
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(line);
            text
        }
        None => line.to_string(),
    };
    doc.passthrough.insert(key.into(), std::sync::Arc::new(updated.into_bytes()));
}

fn remove_manifest_lines(doc: &mut wordcraft_doc::Document, key: &str) {
    let Some(existing) = doc.passthrough.get(key) else { return };
    let text = String::from_utf8_lossy(existing);
    let mut kept = String::new();
    for line in text.lines() {
        if !line.split('\t').any(|f| f.eq_ignore_ascii_case(COMPARE_HF_PART)) {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if kept.is_empty() {
        doc.passthrough.remove(key);
    } else {
        doc.passthrough.insert(key.into(), std::sync::Arc::new(kept.into_bytes()));
    }
}

/// Clears any Compare header/footer slot-evidence record from `doc.passthrough`.
pub(crate) fn clear_compare_hf_state(doc: &mut wordcraft_doc::Document) {
    let keys: Vec<String> = doc.passthrough.keys().filter(|k| k.eq_ignore_ascii_case(COMPARE_HF_PART)).cloned().collect();
    for key in keys {
        doc.passthrough.remove(&key);
    }
    remove_manifest_lines(doc, COMPARE_HF_EMBEDDED);
    remove_manifest_lines(doc, COMPARE_HF_ROOTS);
}

/// Maximum raw XML payload size read/written for Compare header/footer slot-evidence state (hostile DOCX guard).
const MAX_COMPARE_HF_XML_BYTES: usize = 4 * 1024 * 1024;
/// Maximum deduplicated `RemovedHfSlot` entries retained/accepted for Compare evidence.
const MAX_COMPARE_HF_REMOVED: usize = 65_536;
/// Maximum deduplicated `InsertedHfSlot` entries retained/accepted for Compare evidence.
const MAX_COMPARE_HF_INSERTED: usize = 65_536;
/// Maximum deduplicated `CompareSepCarrier` entries retained/accepted for Compare evidence.
const MAX_COMPARE_HF_SEP_CARRIERS: usize = 1_024;
/// Maximum distinct interned revision keys retained/accepted for Compare evidence.
const MAX_COMPARE_HF_REVS: usize = 65_536;
/// Maximum distinct interned fingerprints retained/accepted for Compare evidence.
const MAX_COMPARE_HF_FPS: usize = 65_536;

/// Writes Compare header/footer slot-evidence state into `doc.passthrough` in compact interned
/// form, clearing it when empty. Fails explicitly if the serialized evidence exceeds any reader
/// bound so Compare never returns a document whose evidence would be silently discarded.
pub(crate) fn try_set_compare_hf_state(doc: &mut wordcraft_doc::Document, state: &CompareHfState) -> Result<(), String> {
    if state.is_empty() {
        clear_compare_hf_state(doc);
        return Ok(());
    }

    let mut revs: Vec<(String, String)> = Vec::new();
    let mut rev_map: std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), usize> = std::collections::HashMap::new();
    let mut fps: Vec<u64> = Vec::new();
    let mut fp_map: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();

    let mut get_rev = |author: &std::sync::Arc<str>, date: &std::sync::Arc<str>| -> Result<usize, String> {
        let key = (std::sync::Arc::clone(author), std::sync::Arc::clone(date));
        if let Some(&idx) = rev_map.get(&key) {
            return Ok(idx);
        }
        if revs.len() >= MAX_COMPARE_HF_REVS {
            return Err(format!("compare header/footer evidence exceeded maximum revision key table size ({MAX_COMPARE_HF_REVS})"));
        }
        let idx = revs.len();
        revs.push((author.to_string(), date.to_string()));
        rev_map.insert(key, idx);
        Ok(idx)
    };
    let mut get_fp = |fp: u64| -> Result<usize, String> {
        if let Some(&idx) = fp_map.get(&fp) {
            return Ok(idx);
        }
        if fps.len() >= MAX_COMPARE_HF_FPS {
            return Err(format!("compare header/footer evidence exceeded maximum fingerprint table size ({MAX_COMPARE_HF_FPS})"));
        }
        let idx = fps.len();
        fps.push(fp);
        fp_map.insert(fp, idx);
        Ok(idx)
    };

    let mut seen_removed: std::collections::HashSet<(Option<usize>, u8)> = std::collections::HashSet::new();
    let mut removed = Vec::with_capacity(state.removed.len().min(MAX_COMPARE_HF_REMOVED));
    for entry in &state.removed {
        if entry.slot < 6 && seen_removed.insert((entry.sec, entry.slot)) {
            if removed.len() >= MAX_COMPARE_HF_REMOVED {
                return Err(format!("compare header/footer evidence exceeded maximum removed slot record limit ({MAX_COMPARE_HF_REMOVED})"));
            }
            let r = get_rev(&entry.author, &entry.date)?;
            let f = get_fp(entry.fingerprint)?;
            removed.push(WireRemovedHfSlot { s: entry.sec, l: entry.slot, r, f });
        }
    }

    let mut seen_inserted: std::collections::HashSet<(Option<usize>, u8)> = std::collections::HashSet::new();
    let mut inserted = Vec::with_capacity(state.inserted.len().min(MAX_COMPARE_HF_INSERTED));
    for entry in &state.inserted {
        if entry.slot < 6 && seen_inserted.insert((entry.sec, entry.slot)) {
            if inserted.len() >= MAX_COMPARE_HF_INSERTED {
                return Err(format!("compare header/footer evidence exceeded maximum inserted slot record limit ({MAX_COMPARE_HF_INSERTED})"));
            }
            let r = get_rev(&entry.author, &entry.date)?;
            let f = get_fp(entry.fingerprint)?;
            inserted.push(WireInsertedHfSlot {
                s: entry.sec,
                l: entry.slot,
                r,
                f,
                d: entry.staged_on_deleted_break,
                nb: entry.native_before,
                na: entry.native_after,
                cb: entry.compare_before,
                ca: entry.compare_after,
            });
        }
    }

    let mut seen_sep: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut sep_carriers = Vec::with_capacity(state.sep_carriers.len().min(MAX_COMPARE_HF_SEP_CARRIERS));
    for entry in &state.sep_carriers {
        if seen_sep.insert(entry.block_idx) {
            if sep_carriers.len() >= MAX_COMPARE_HF_SEP_CARRIERS {
                return Err(format!("compare header/footer evidence exceeded maximum separator record limit ({MAX_COMPARE_HF_SEP_CARRIERS})"));
            }
            let r = get_rev(&entry.author, &entry.date)?;
            let pf = get_fp(entry.prev_fp)?;
            let tf = get_fp(entry.table_fp)?;
            sep_carriers.push(WireCompareSepCarrier { b: entry.block_idx, r, s: entry.sep_has_section, pf, tf });
        }
    }

    if removed.is_empty() && inserted.is_empty() && sep_carriers.is_empty() {
        clear_compare_hf_state(doc);
        return Ok(());
    }

    let wire = WireCompareHfState { revs, fps, removed, inserted, sep_carriers };
    let json = serde_json::to_string(&wire).map_err(|e| format!("failed to serialize compare header/footer evidence: {e}"))?;
    let xml = format!("{COMPARE_HF_OPEN}{}{COMPARE_HF_CLOSE}", xml_escape_text(&json));
    if xml.len() > MAX_COMPARE_HF_XML_BYTES {
        return Err(format!("compare header/footer evidence payload ({} bytes) exceeds maximum size ({MAX_COMPARE_HF_XML_BYTES} bytes)", xml.len()));
    }
    clear_compare_hf_state(doc);
    doc.passthrough.insert(COMPARE_HF_PART.into(), std::sync::Arc::new(xml.into_bytes()));
    append_manifest_line(doc, COMPARE_HF_EMBEDDED, &format!("P\t{COMPARE_HF_PART}\tapplication/xml\n"));
    append_manifest_line(doc, COMPARE_HF_ROOTS, &format!("D\t{COMPARE_HF_REL}\t{COMPARE_HF_PART}\n"));
    Ok(())
}

/// Reads, bounds, and deduplicates the Compare header/footer slot-evidence state from
/// `doc.passthrough`, if present and well-formed.
pub(crate) fn compare_hf_state(doc: &wordcraft_doc::Document) -> Option<CompareHfState> {
    let bytes = doc.passthrough.iter().find(|(k, _)| k.eq_ignore_ascii_case(COMPARE_HF_PART)).map(|(_, v)| v)?;
    if bytes.len() > MAX_COMPARE_HF_XML_BYTES {
        return None;
    }
    let xml = std::str::from_utf8(bytes).ok()?;
    let open_start = xml.find(&format!("<{COMPARE_HF_TAG}"))?;
    let after_open = xml.get(open_start..)?;
    let open_end = after_open.find('>')?;
    let open_tag = after_open.get(..open_end)?;
    if !open_tag.contains(COMPARE_HF_KIND) {
        return None;
    }
    let body = after_open.get(open_end + 1..)?;
    let close_start = body.find(COMPARE_HF_CLOSE)?;
    let json = xml_unescape_text(body.get(..close_start)?);
    let raw: WireCompareHfState = serde_json::from_str(&json).ok()?;
    if raw.revs.len() > MAX_COMPARE_HF_REVS || raw.fps.len() > MAX_COMPARE_HF_FPS {
        return None;
    }

    let revs: Vec<(std::sync::Arc<str>, std::sync::Arc<str>)> =
        raw.revs.into_iter().map(|(a, d)| (std::sync::Arc::from(a), std::sync::Arc::from(d))).collect();
    let fps = raw.fps;

    // Deduplicate and bound records before any downstream resolution or fingerprinting work.
    let mut seen_removed: std::collections::HashSet<(Option<usize>, u8)> = std::collections::HashSet::new();
    let mut removed = Vec::with_capacity(raw.removed.len().min(MAX_COMPARE_HF_REMOVED));
    for entry in raw.removed {
        if entry.l < 6
            && let Some((author, date)) = revs.get(entry.r)
            && let Some(&fingerprint) = fps.get(entry.f)
            && seen_removed.insert((entry.s, entry.l))
        {
            removed.push(RemovedHfSlot {
                sec: entry.s,
                slot: entry.l,
                author: std::sync::Arc::clone(author),
                date: std::sync::Arc::clone(date),
                fingerprint,
            });
            if removed.len() >= MAX_COMPARE_HF_REMOVED {
                break;
            }
        }
    }

    let mut seen_inserted: std::collections::HashSet<(Option<usize>, u8)> = std::collections::HashSet::new();
    let mut inserted = Vec::with_capacity(raw.inserted.len().min(MAX_COMPARE_HF_INSERTED));
    for entry in raw.inserted {
        if entry.l < 6
            && let Some((author, date)) = revs.get(entry.r)
            && let Some(&fingerprint) = fps.get(entry.f)
            && seen_inserted.insert((entry.s, entry.l))
        {
            inserted.push(InsertedHfSlot {
                sec: entry.s,
                slot: entry.l,
                author: std::sync::Arc::clone(author),
                date: std::sync::Arc::clone(date),
                fingerprint,
                staged_on_deleted_break: entry.d,
                native_before: entry.nb,
                native_after: entry.na,
                compare_before: entry.cb,
                compare_after: entry.ca,
            });
            if inserted.len() >= MAX_COMPARE_HF_INSERTED {
                break;
            }
        }
    }

    let mut seen_sep: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut sep_carriers = Vec::with_capacity(raw.sep_carriers.len().min(MAX_COMPARE_HF_SEP_CARRIERS));
    for entry in raw.sep_carriers {
        if let Some((author, date)) = revs.get(entry.r)
            && let Some(&prev_fp) = fps.get(entry.pf)
            && let Some(&table_fp) = fps.get(entry.tf)
            && seen_sep.insert(entry.b)
        {
            sep_carriers.push(CompareSepCarrier {
                block_idx: entry.b,
                author: std::sync::Arc::clone(author),
                date: std::sync::Arc::clone(date),
                sep_has_section: entry.s,
                prev_fp,
                table_fp,
            });
            if sep_carriers.len() >= MAX_COMPARE_HF_SEP_CARRIERS {
                break;
            }
        }
    }

    let state = CompareHfState { removed, inserted, sep_carriers };
    (!state.is_empty()).then_some(state)
}

fn sec_slot_ids(sec: &wordcraft_doc::section::SectionProps) -> [Option<u32>; 6] {
    [sec.headers.default, sec.headers.first, sec.headers.even, sec.footers.default, sec.footers.first, sec.footers.even]
}

/// Stable `(author, date)` revision key across DOCX round-trip.
pub(crate) fn compare_rev_key(doc: &wordcraft_doc::Document, rev_id: u32) -> (std::sync::Arc<str>, std::sync::Arc<str>) {
    doc.revisions
        .get(rev_id as usize)
        .map(|r| (std::sync::Arc::from(r.author.as_str()), std::sync::Arc::from(r.date.as_str())))
        .unwrap_or_else(|| (std::sync::Arc::from(""), std::sync::Arc::from(rev_id.to_string())))
}

/// Returns `Some((author, date))` when `part` is a header or footer whose entire content (every
/// paragraph's runs and paragraph mark, including inside any tables) is marked inserted by a
/// single `(author, date)` revision key and carries no deletions; `None` otherwise.
pub(crate) fn wholly_inserted_single_rev(
    doc: &wordcraft_doc::Document,
    part: &wordcraft_doc::Part,
) -> Option<(std::sync::Arc<str>, std::sync::Arc<str>)> {
    if !matches!(part.kind, PartKind::Header | PartKind::Footer) || part.blocks.is_empty() {
        return None;
    }
    let mut rev_key: Option<(std::sync::Arc<str>, std::sync::Arc<str>)> = None;
    let mut saw_para = false;
    let mut stack: Vec<&Block> = part.blocks.iter().map(|b| &**b).collect();
    while let Some(block) = stack.pop() {
        match block {
            Block::Para(p) => {
                saw_para = true;
                if p.mark.del.is_some() {
                    return None;
                }
                let mark_key = compare_rev_key(doc, p.mark.ins?);
                if let Some(ref existing) = rev_key {
                    if *existing != mark_key {
                        return None;
                    }
                } else {
                    rev_key = Some(mark_key);
                }
                for r in &p.runs {
                    if r.props.del.is_some() {
                        return None;
                    }
                    let run_key = compare_rev_key(doc, r.props.ins?);
                    if rev_key.as_ref() != Some(&run_key) {
                        return None;
                    }
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(|b| &**b));
                    }
                }
            }
        }
    }
    if saw_para { rev_key } else { None }
}

/// Resolves which `(slot, part_id)` pairs in `(doc, break_info, last_slots)` correspond to
/// Compare-inserted records in `entries` whose revision key is in `allowed_revs`.
///
/// Preserves the association between each recorded carrier and its own inserted part (grouping
/// shared carriers by `compare_before`): verifies exact recorded carriers first (enforcing native
/// boundary and pairwise native-gap constraints), and reconciles shifted ordinals only when there
/// is a unique unambiguous order-preserving assignment so coincidental native twins are never
/// stripped.
pub(crate) fn resolve_compare_inserted_pids_for_breaks(
    doc: &wordcraft_doc::Document,
    break_info: &[(bool, [Option<u32>; 6])],
    last_slots: [Option<u32>; 6],
    entries: &[InsertedHfSlot],
    allowed_revs: &std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>,
    only_staged_deleted: bool,
    fp_cache: &mut HfFingerprintCache,
) -> [std::collections::HashSet<u32>; 6] {
    let mut verified: [std::collections::HashSet<u32>; 6] = std::array::from_fn(|_| std::collections::HashSet::new());
    if entries.is_empty() || allowed_revs.is_empty() {
        return verified;
    }

    type EntryKey = (u8, std::sync::Arc<str>, std::sync::Arc<str>, u64);
    let mut active_slots = [false; 6];
    let mut groups: std::collections::HashMap<EntryKey, Vec<&InsertedHfSlot>> = std::collections::HashMap::new();
    for entry in entries {
        let slot = entry.slot as usize;
        if slot >= 6 {
            continue;
        }
        let rev_key = (std::sync::Arc::clone(&entry.author), std::sync::Arc::clone(&entry.date));
        if !allowed_revs.contains(&rev_key) {
            continue;
        }
        if let Some(flag) = active_slots.get_mut(slot) {
            *flag = true;
        }
        groups.entry((entry.slot, rev_key.0, rev_key.1, entry.fingerprint)).or_default().push(entry);
    }
    if groups.is_empty() {
        return verified;
    }

    // Scan ALL document carriers once (including live breaks even when `only_staged_deleted` is
    // true so `key_pids` matches Compare-time document order and native counts), caching per-part
    // revision and fingerprint checks so each distinct part ID is traversed at most once.
    let mut rev_cache: std::collections::HashMap<u32, Option<(std::sync::Arc<str>, std::sync::Arc<str>)>> = std::collections::HashMap::new();
    let mut key_pids: std::collections::HashMap<EntryKey, Vec<u32>> = std::collections::HashMap::new();
    let mut key_pid_seen: std::collections::HashSet<(EntryKey, u32)> = std::collections::HashSet::new();
    let mut pid_on_deleted_break: std::collections::HashSet<(u8, u32)> = std::collections::HashSet::new();

    let mut visit_carrier = |is_del_break: bool, slots: [Option<u32>; 6]| {
        for (slot, active) in active_slots.iter().enumerate() {
            if !*active {
                continue;
            }
            let Some(pid) = slots.get(slot).copied().flatten() else { continue };
            let rev_opt = rev_cache.entry(pid).or_insert_with(|| doc.parts.get(&pid).and_then(|part| wholly_inserted_single_rev(doc, part))).clone();
            let Some(rev_key) = rev_opt else { continue };
            if !allowed_revs.contains(&rev_key) {
                continue;
            }
            let Some(fp) = fp_cache.part(doc, pid) else {
                continue;
            };
            let key: EntryKey = (slot as u8, rev_key.0, rev_key.1, fp);
            if !groups.contains_key(&key) {
                continue;
            }
            if is_del_break {
                pid_on_deleted_break.insert((slot as u8, pid));
            }
            if key_pid_seen.insert((key.clone(), pid)) {
                key_pids.entry(key).or_default().push(pid);
            }
        }
    };

    for &(is_del, slots) in break_info {
        visit_carrier(is_del, slots);
    }
    visit_carrier(false, last_slots);

    let carrier_pid = |sec: Option<usize>, slot: usize| -> Option<u32> {
        match sec {
            None => last_slots.get(slot).copied().flatten(),
            Some(ord) => break_info.get(ord).and_then(|(_, slots)| slots.get(slot).copied().flatten()),
        }
    };

    struct ComparePartGroup {
        carriers: Vec<Option<usize>>,
        compare_before: usize,
        compare_after: usize,
        native_before: usize,
        native_after: usize,
        has_staged_deleted: bool,
        consistent: bool,
    }

    for (key, group_entries) in groups {
        let slot = key.0 as usize;
        let Some(pids) = key_pids.get(&key) else { continue };
        let m = pids.len();
        if m == 0 {
            continue;
        }
        let mut by_part: std::collections::BTreeMap<usize, ComparePartGroup> = std::collections::BTreeMap::new();
        for entry in group_entries {
            let entry_staged = entry.staged_on_deleted_break || entry.sec.and_then(|ord| break_info.get(ord)).is_some_and(|(is_del, _)| *is_del);
            by_part
                .entry(entry.compare_before)
                .and_modify(|g| {
                    g.carriers.push(entry.sec);
                    g.has_staged_deleted |= entry_staged;
                    if g.compare_after != entry.compare_after || g.native_before != entry.native_before || g.native_after != entry.native_after {
                        g.consistent = false;
                    }
                })
                .or_insert_with(|| ComparePartGroup {
                    carriers: vec![entry.sec],
                    compare_before: entry.compare_before,
                    compare_after: entry.compare_after,
                    native_before: entry.native_before,
                    native_after: entry.native_after,
                    has_staged_deleted: entry_staged,
                    consistent: true,
                });
        }
        let parts: Vec<ComparePartGroup> = by_part.into_values().collect();
        let k = parts.len();
        if k == 0 {
            continue;
        }
        if only_staged_deleted && !parts.iter().any(|g| g.has_staged_deleted) {
            continue;
        }

        let has_native_twins = parts.iter().any(|g| g.native_before > 0 || g.native_after > 0);
        let expected_total: Option<usize> = (|| {
            let first = parts.first()?;
            let total_native = first.native_before.checked_add(first.native_after)?;
            let mut prev_nb = 0usize;
            for (idx, g) in parts.iter().enumerate() {
                if !g.consistent
                    || g.compare_before != idx
                    || g.compare_before.checked_add(1)?.checked_add(g.compare_after)? != k
                    || g.native_before.checked_add(g.native_after)? != total_native
                    || g.native_before < prev_nb
                {
                    return None;
                }
                prev_nb = g.native_before;
            }
            k.checked_add(total_native)
        })();

        let pid_idx: std::collections::HashMap<u32, usize> = pids.iter().enumerate().map(|(i, &pid)| (pid, i)).collect();

        // Step 1: Verify exact recorded carriers first, enforcing native boundary and pairwise
        // native-gap constraints so an ordinal shift that lands a native twin on a Compare
        // carrier's old ordinal is immediately detected as a collision.
        let mut exact: Vec<Option<usize>> = vec![None; k];
        let mut exact_collision = false;
        for (gi, g) in parts.iter().enumerate() {
            let mut matched_idx: Option<usize> = None;
            for &sec in &g.carriers {
                if let Some(pid) = carrier_pid(sec, slot)
                    && let Some(&idx) = pid_idx.get(&pid)
                {
                    match matched_idx {
                        None => matched_idx = Some(idx),
                        Some(prev) if prev == idx => {}
                        Some(_) => {
                            exact_collision = true;
                            break;
                        }
                    }
                }
            }
            if exact_collision {
                break;
            }
            if let Some(idx) = matched_idx {
                if idx < g.native_before || m.saturating_sub(1).saturating_sub(idx) < g.native_after {
                    exact_collision = true;
                    break;
                }
                exact[gi] = Some(idx);
            }
        }
        if !exact_collision {
            let mut prev: Option<(usize, usize)> = None;
            for (gi, &opt_idx) in exact.iter().enumerate() {
                let Some(idx) = opt_idx else { continue };
                if let Some((prev_gi, prev_idx)) = prev {
                    let required_native_gap = parts[gi].native_before.saturating_sub(parts[prev_gi].native_before);
                    if idx <= prev_idx || idx - prev_idx - 1 < required_native_gap {
                        exact_collision = true;
                        break;
                    }
                }
                prev = Some((gi, idx));
            }
        }

        let mut emit = |pid: u32, staged_ok: bool| {
            if only_staged_deleted && !(staged_ok && pid_on_deleted_break.contains(&(key.0, pid))) {
                return;
            }
            if let Some(dst) = verified.get_mut(slot) {
                dst.insert(pid);
            }
        };

        if !exact_collision && exact.iter().all(Option::is_some) {
            for (g, opt_idx) in parts.iter().zip(exact.into_iter()) {
                if let Some(idx) = opt_idx
                    && let Some(&pid) = pids.get(idx)
                {
                    emit(pid, g.has_staged_deleted);
                }
            }
        } else if expected_total == Some(m) {
            // Exact total distinct part count preserved (e.g. after `layout.break` splits):
            // the pigeonhole order-preserving assignment `compare_before + native_before` is unique.
            for g in &parts {
                if let Some(&pid) = pids.get(g.compare_before.saturating_add(g.native_before)) {
                    emit(pid, g.has_staged_deleted);
                }
            }
        } else if !has_native_twins && m <= k {
            if !only_staged_deleted || parts.iter().all(|g| g.has_staged_deleted) {
                for &pid in pids {
                    emit(pid, true);
                }
            } else if !exact_collision {
                for (g, opt_idx) in parts.iter().zip(exact.into_iter()) {
                    if let Some(idx) = opt_idx
                        && let Some(&pid) = pids.get(idx)
                    {
                        emit(pid, g.has_staged_deleted);
                    }
                }
            }
        } else if !exact_collision {
            // Unshifted partial survival (e.g. one Compare part edited, or an extra post-Compare
            // native twin added without moving ordinals): clear only verified exact carriers.
            for (g, opt_idx) in parts.iter().zip(exact.into_iter()) {
                if let Some(idx) = opt_idx
                    && let Some(&pid) = pids.get(idx)
                {
                    emit(pid, g.has_staged_deleted);
                }
            }
        }
        // Otherwise: ordinals moved AND the distinct part count changed while native twins exist —
        // ambiguous, so refuse to guess and leave native headers untouched.
    }

    verified
}

/// Invalidates Compare slot evidence targeting `part_id` (e.g. after a user edits or replaces a
/// final header/footer via `insert.header` / `insert.footer`).
pub(crate) fn invalidate_compare_hf_for_part(doc: &mut wordcraft_doc::Document, part_id: u32) {
    let Some(mut state) = compare_hf_state(doc) else { return };
    let last_slots = sec_slot_ids(&doc.last_section);
    let mut break_slots: Vec<[Option<u32>; 6]> = Vec::new();
    for b in &doc.body {
        if let Block::Para(p) = &**b
            && let Some(sec) = p.section.as_deref()
        {
            break_slots.push(sec_slot_ids(sec));
        }
    }
    let before = (state.removed.len(), state.inserted.len());
    state.removed.retain(|entry| {
        let cur = match entry.sec {
            None => last_slots.get(entry.slot as usize).copied().flatten(),
            Some(ord) => break_slots.get(ord).and_then(|s| s.get(entry.slot as usize).copied().flatten()),
        };
        cur != Some(part_id)
    });
    state.inserted.retain(|entry| {
        let cur = match entry.sec {
            None => last_slots.get(entry.slot as usize).copied().flatten(),
            Some(ord) => break_slots.get(ord).and_then(|s| s.get(entry.slot as usize).copied().flatten()),
        };
        cur != Some(part_id)
    });
    if (state.removed.len(), state.inserted.len()) != before {
        let _ = try_set_compare_hf_state(doc, &state);
    }
}

/// Invalidates Compare slot evidence for one `(sec, slot)` pair.
pub(crate) fn invalidate_compare_hf_slot(doc: &mut wordcraft_doc::Document, sec: Option<usize>, slot: u8) {
    let Some(mut state) = compare_hf_state(doc) else { return };
    let before = (state.removed.len(), state.inserted.len());
    state.removed.retain(|entry| !(entry.sec == sec && entry.slot == slot));
    state.inserted.retain(|entry| !(entry.sec == sec && entry.slot == slot));
    if (state.removed.len(), state.inserted.len()) != before {
        let _ = try_set_compare_hf_state(doc, &state);
    }
}

/// Invalidates Compare slot evidence for all header slots (`0..3`) or footer slots (`3..6`).
pub(crate) fn invalidate_compare_hf_kind(doc: &mut wordcraft_doc::Document, header: bool, all_sections: bool) {
    let Some(mut state) = compare_hf_state(doc) else { return };
    let matches_kind = |slot: u8| if header { slot < 3 } else { (3..6).contains(&slot) };
    let before = (state.removed.len(), state.inserted.len());
    state.removed.retain(|entry| !(matches_kind(entry.slot) && (all_sections || entry.sec.is_none())));
    state.inserted.retain(|entry| !(matches_kind(entry.slot) && (all_sections || entry.sec.is_none())));
    if (state.removed.len(), state.inserted.len()) != before {
        let _ = try_set_compare_hf_state(doc, &state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wordcraft_doc::section::{HeaderSet, SectionProps};
    use wordcraft_doc::{Block, Document, Paragraph, PartKind, para_block};

    /// #6276 CR4 finding 5: `strip_headers` uses O(1) membership lookup over a large reference
    /// set (10k header/footer parts), clears both header and footer slots on each matching section
    /// paragraph, and leaves unrelated section paragraphs untouched.
    #[test]
    fn strip_headers_clears_both_header_and_footer_sets_at_10k_refs_without_touching_unrelated() {
        let mut doc = Document::new();
        doc.body.clear();

        let keep_hdr = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Keep H", Default::default()))]);
        let keep_ftr = doc.add_part(PartKind::Footer, vec![para_block(Paragraph::with_text("Keep F", Default::default()))]);
        let mut keep_para = Paragraph::new();
        keep_para.section = Some(Box::new(SectionProps {
            headers: HeaderSet { default: Some(keep_hdr), ..Default::default() },
            footers: HeaderSet { default: Some(keep_ftr), ..Default::default() },
            ..SectionProps::default()
        }));
        let keep_arc = Arc::new(Block::Para(keep_para));
        doc.body.push(Arc::clone(&keep_arc));

        const SECTIONS: usize = 5_000;
        let mut to_strip = Vec::with_capacity(SECTIONS * 2 + 2);
        for _ in 0..SECTIONS {
            let hid = doc.add_part(PartKind::Header, vec![para_block(Paragraph::new())]);
            let fid = doc.add_part(PartKind::Footer, vec![para_block(Paragraph::new())]);
            to_strip.push(hid);
            to_strip.push(fid);
            let mut p = Paragraph::new();
            p.section = Some(Box::new(SectionProps {
                headers: HeaderSet { default: Some(hid), ..Default::default() },
                footers: HeaderSet { default: Some(fid), ..Default::default() },
                ..SectionProps::default()
            }));
            doc.body.push(Arc::new(Block::Para(p)));
        }
        let last_h = doc.add_part(PartKind::Header, vec![para_block(Paragraph::new())]);
        let last_f = doc.add_part(PartKind::Footer, vec![para_block(Paragraph::new())]);
        to_strip.push(last_h);
        to_strip.push(last_f);
        doc.last_section.headers.default = Some(last_h);
        doc.last_section.footers.default = Some(last_f);

        assert!(strip_headers(&mut doc, &to_strip));
        assert!(Arc::ptr_eq(&doc.body[0], &keep_arc), "unrelated section paragraph is not cloned or touched");
        assert_eq!(doc.body[0].as_para().unwrap().section.as_ref().unwrap().headers.default, Some(keep_hdr));
        assert_eq!(doc.body[0].as_para().unwrap().section.as_ref().unwrap().footers.default, Some(keep_ftr));
        for blk in &doc.body[1..] {
            let sec = blk.as_para().unwrap().section.as_ref().unwrap();
            assert_eq!(sec.headers, HeaderSet::default(), "all stripped headers cleared");
            assert_eq!(sec.footers, HeaderSet::default(), "all stripped footers cleared");
        }
        assert_eq!(doc.last_section.headers, HeaderSet::default());
        assert_eq!(doc.last_section.footers, HeaderSet::default());
        assert_eq!(doc.parts.len(), 2, "only kept header and footer remain");
        assert!(doc.parts.contains_key(&keep_hdr) && doc.parts.contains_key(&keep_ftr));
    }
}
