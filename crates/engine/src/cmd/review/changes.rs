use super::{CmdError, CmdResult, InlineObject, Paragraph, Pos, Selection, Session, StoryRef, Value, fmt_revisions, json, p, pos_json, sel_result};

/// Accept or reject the tracked formatting and text of `from..to` in one paragraph (not its mark).
fn resolve_runs(para: &mut wordcraft_doc::Paragraph, from: usize, to: usize, props: bool, accept: bool) -> Result<(), CmdError> {
    if props && (para.props.fmt_change.is_some() || para.props.num_change.is_some()) {
        fmt_revisions::resolve_para(&mut para.props, accept);
        para.touch();
    }
    let ranges: Vec<(usize, usize, bool, bool, bool)> = para
        .run_ranges()
        .filter(|(r, _)| r.end > from && r.start < to)
        .map(|(r, c)| (r.start.max(from), r.end.min(to), c.ins.is_some(), c.del.is_some(), c.fmt_change.is_some()))
        .collect();
    for (a, b, ins, del, fmt) in ranges.into_iter().rev() {
        if (del && accept) || (ins && !accept) {
            para.delete(a, b)?;
        } else if ins || del || fmt {
            para.format(a, b, &|c| {
                c.ins = None;
                c.del = None;
                fmt_revisions::resolve_char(c, accept);
            })?;
        }
    }
    Ok(())
}

/// Removes a resolved empty paragraph when preceded by a paragraph and either:
/// - at the end of its container (`next` is `None`, avoiding a surviving trailing section break
///   whose final section would become empty), OR
/// - immediately before a table (`next` is `Block::Table`) ONLY during Reject All (`!accept`) on a
///   top-level body paragraph with explicit Compare separator provenance (`compare_sep_revs`):
///   `ins_rev_key` is in `compare_sep_revs`, the preceding paragraph carries a matching deleted
///   paragraph mark, and either the separator or the preceding paragraph carried a section break.
/// Never alters native (non-Compare) pre-table revision resolution, and never removes a paragraph
/// separating two tables or a container's sole paragraph.
fn remove_trailing_or_compare_pre_table_para(
    s: &mut Session,
    story: StoryRef,
    path: &wordcraft_doc::Path,
    accept: bool,
    compare_pre_table: Option<(&std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>, Option<u32>, bool)>,
) -> Result<bool, CmdError> {
    if !s.doc.para(story, path).is_some_and(|p| p.is_empty() && p.section.is_none()) {
        return Ok(false);
    }
    let idx = path.last();
    let next = s.doc.block(story, &path.with_last(idx.saturating_add(1)));
    let prev = idx.checked_sub(1).and_then(|i| s.doc.block(story, &path.with_last(i)));
    let can_remove = match next {
        None => matches!(
            prev,
            Some(wordcraft_doc::Block::Para(prev_p))
                if !(story == StoryRef::Body && path.0.len() == 1 && prev_p.section.is_some())
                    || (prev_p.mark.del.is_some() && accept)
                    || (prev_p.mark.ins.is_some() && !accept)
        ),
        Some(wordcraft_doc::Block::Table(_)) => {
            if !accept
                && story == StoryRef::Body
                && path.0.len() == 1
                && let Some((sep_revs, Some(ins_id), dropped_section)) = compare_pre_table
                && let Some(wordcraft_doc::Block::Para(prev_p)) = prev
                && let Some(prev_del_id) = prev_p.mark.del
                && (dropped_section || prev_p.section.is_some())
            {
                let ins_key = del_rev_key(&s.doc, ins_id);
                let prev_del_key = del_rev_key(&s.doc, prev_del_id);
                ins_key == prev_del_key && sep_revs.contains(&ins_key)
            } else {
                false
            }
        }
        Some(wordcraft_doc::Block::Para(_)) => false,
    };
    if !can_remove {
        return Ok(false);
    }
    s.doc.remove_block(story, path)?;
    Ok(true)
}

enum ParaResolution {
    Unchanged,
    Joined(usize),
    RemovedEmpty,
}

/// Accept or reject a revision range in one paragraph; `mark` includes its paragraph mark (and
/// the section break on it), `props` the paragraph's own formatting change. Returns whether the
/// next paragraph moved into this path (with how many bytes of this paragraph precede it) or a
/// trailing empty paragraph (or Compare-produced pre-table separator on Reject All) was removed
/// whole.
fn resolve_para(
    s: &mut Session,
    story: StoryRef,
    path: &wordcraft_doc::Path,
    (from, to): (usize, usize),
    (mark, props): (bool, bool),
    accept: bool,
    compare_sep_revs: Option<&std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>>,
) -> Result<ParaResolution, CmdError> {
    let para = s.doc.para_mut(story, path)?;
    resolve_runs(para, from, to, props, accept)?;
    if !mark {
        return Ok(ParaResolution::Unchanged);
    }
    if para.mark.fmt_change.is_some() || para.section.as_ref().is_some_and(|x| x.fmt_change.is_some()) {
        fmt_revisions::resolve_char(&mut para.mark, accept);
        if let Some(sec) = para.section.as_deref_mut() {
            fmt_revisions::resolve_section(sec, accept);
        }
        para.touch();
    }
    let (ins, del) = (para.mark.ins, para.mark.del);
    if ins.is_none() && del.is_none() {
        return Ok(ParaResolution::Unchanged);
    }
    let prefix_len = para.len();
    // An inserted paragraph mark that is rejected, or a deleted one that is accepted, goes away:
    // the next paragraph joins this one (the split is undone). A paragraph left empty goes away
    // whole, so the next one keeps its own style and numbering, as in Word. The sole paragraph of
    // a story or cell can't go, so it just stops being a revision; a trailing empty paragraph
    // preceded by another paragraph is removed whole by `remove_trailing_para` (#3750). An empty
    // paragraph (or a final paragraph with no following paragraph to join) whose mark carries a
    // section break drops its break first so its section joins the following one (#5667).
    if (del.is_some() && accept) || (ins.is_some() && !accept) {
        let has_next = crate::cmd::has_next_para(s, story, path);
        let drop_section = story == StoryRef::Body
            && path.0.len() == 1
            && s.doc.para(story, path).is_some_and(|p| p.section.is_some() && (p.is_empty() || !has_next));
        if drop_section {
            s.doc.remove_section_break(path.last());
        }
        if crate::cmd::remove_empty_para(s, story, path)? {
            return Ok(ParaResolution::Joined(0));
        }
        if crate::cmd::join_next_para(s, story, path)? {
            return Ok(ParaResolution::Joined(prefix_len));
        }
        let pre_table_ctx = compare_sep_revs.map(|revs| (revs, ins, drop_section));
        if remove_trailing_or_compare_pre_table_para(s, story, path, accept, pre_table_ctx)? {
            return Ok(ParaResolution::RemovedEmpty);
        }
    }
    let para = s.doc.para_mut(story, path)?;
    para.mark.ins = None;
    para.mark.del = None;
    para.touch();
    Ok(ParaResolution::Unchanged)
}

/// Accept or reject the changes of the table cell `path` is in: the table's, its row's and the
/// cell's own. Returns whether there were any.
fn resolve_cell(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path, accept: bool) -> Result<bool, CmdError> {
    let Some((tp, r, c)) = path.cell() else { return Ok(false) };
    let has = s.doc.table(story, &tp).is_some_and(|t| {
        let row = t.rows.get(r);
        t.props.fmt_change.is_some()
            || row.is_some_and(|x| x.props.fmt_change.is_some())
            || row.and_then(|x| x.cells.get(c)).is_some_and(|x| x.props.fmt_change.is_some())
    });
    if !has {
        return Ok(false);
    }
    let t = s.doc.table_mut(story, &tp)?;
    fmt_revisions::resolve_table(t, accept);
    if let Some(row) = t.rows.get_mut(r) {
        fmt_revisions::resolve_row(row, accept);
        if let Some(cell) = row.cells.get_mut(c) {
            fmt_revisions::resolve_cell(cell, accept);
        }
    }
    Ok(true)
}

/// Accept or reject every style-definition change when the whole body is selected. A text range
/// that merely begins at the document start must not resolve unrelated style revisions.
fn resolve_styles_sel(s: &mut Session, whole_body: bool, accept: bool) -> Result<bool, CmdError> {
    if !whole_body {
        return Ok(false);
    }
    if !s.doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        return Ok(false);
    }
    for st in &mut std::sync::Arc::make_mut(&mut s.doc.styles).styles {
        fmt_revisions::resolve_style(st, accept);
    }
    Ok(true)
}

/// The style-definition change Next / Previous Change selected (#2697). Every style change sits
/// at the same collapsed anchor at the start of the document, so the selection alone can't say
/// which one it is: this does, for the Accept or Reject that follows, while the selection stays
/// where the navigation left it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StyleTarget {
    document: u64,
    sel: Selection,
    style: String,
    rev: u32,
}

/// The navigated style change, when the selection is still the one navigation made.
fn navigated_style(s: &Session) -> Option<StyleTarget> {
    s.review_style.clone().filter(|t| t.document == s.document_id() && t.sel == s.sel)
}

/// Accept or reject the navigated style change alone: that revision in that style. Returns whether
/// it was still there.
fn resolve_style_change(s: &mut Session, t: &StyleTarget, accept: bool) -> bool {
    let revs = |st: &wordcraft_doc::styles::Style| [st.para_change.as_ref().map(|c| c.rev), st.chr_change.as_ref().map(|c| c.rev)];
    if !s.doc.styles.styles.iter().any(|st| st.id == t.style && revs(st).contains(&Some(t.rev))) {
        return false;
    }
    for st in std::sync::Arc::make_mut(&mut s.doc.styles).styles.iter_mut().filter(|st| st.id == t.style) {
        fmt_revisions::resolve_style_rev(st, t.rev, accept);
    }
    true
}

/// Select change `c` and remember which style change it is, if it is one.
fn select_change(s: &mut Session, c: &Change) {
    s.sel = Selection { anchor: c.a.clone(), focus: c.b.clone() };
    s.review_style = c.style.clone().zip(c.rev).map(|(style, rev)| StyleTarget { document: s.document_id(), sel: s.sel.clone(), style, rev });
}

/// A tracked change, for navigation and the Reviewing Pane: its range, kind (`insert`,
/// `delete`, `format`), revision, and for a formatting change the properties it set; for a
/// style-definition change, the style's id.
struct Change {
    a: Pos,
    b: Pos,
    kind: &'static str,
    rev: Option<u32>,
    props: Vec<Value>,
    style: Option<String>,
}

impl Change {
    fn format(a: Pos, b: Pos, rev: u32, props: Vec<Value>) -> Change {
        Change { a, b, kind: "format", rev: Some(rev), props, style: None }
    }
}

/// The tracked paragraph mark at the end of the paragraph at `path`, as a change range: from
/// the paragraph's end to the start of the next paragraph (or the end itself when none follows).
fn mark_change(s: &Session, story: StoryRef, path: &wordcraft_doc::Path) -> Option<Change> {
    let p = s.doc.para(story, path)?;
    let kind = run_kind(&s.doc, p.mark.ins, p.mark.del);
    if kind.is_empty() {
        return None;
    }
    let a = Pos { story, path: path.clone(), off: p.len() };
    let b = if crate::cmd::has_next_para(s, story, path) {
        Pos { story, path: path.with_last(path.last().saturating_add(1)), off: 0 }
    } else {
        a.clone()
    };
    Some(Change { a, b, kind, rev: p.mark.ins.or(p.mark.del), props: Vec::new(), style: None })
}

/// The kind of an insertion / deletion change: `insert`, `delete`, or for one end of a move
/// `moveTo` / `moveFrom`; empty when neither.
fn run_kind(doc: &wordcraft_doc::Document, ins: Option<u32>, del: Option<u32>) -> &'static str {
    match (ins, del) {
        (Some(_), _) if doc.move_name(ins).is_some() => "moveTo",
        (Some(_), _) => "insert",
        (None, Some(_)) if doc.move_name(del).is_some() => "moveFrom",
        (None, Some(_)) => "delete",
        _ => "",
    }
}

/// The moves in the body, for balloons: where each end starts, its author, and whether it is
/// the source (`true`) or the destination.
pub fn move_changes(s: &Session) -> Vec<(Pos, String, bool)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for c in changes(s) {
        let from = match c.kind {
            "moveFrom" => true,
            "moveTo" => false,
            _ => continue,
        };
        let rev = c.rev.and_then(|r| s.doc.revisions.get(r as usize));
        let name = rev.and_then(|r| r.move_name.clone()).unwrap_or_default();
        // One balloon per end (an end runs on across paragraphs).
        if seen.insert((name, from)) {
            out.push((c.a, rev.map(|r| r.author.clone()).unwrap_or_default(), from));
        }
    }
    out
}

/// Accept or reject the tracked text and paragraph marks of the top-level paragraphs in a block
/// list that is not a story (a note separator).
fn resolve_loose_blocks(blocks: &mut wordcraft_doc::Blocks, accept: bool) -> Result<(), CmdError> {
    for b in blocks.iter_mut() {
        let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(b) else { continue };
        let len = p.len();
        resolve_runs(p, 0, len, true, accept)?;
        if p.mark.fmt_change.is_some() || p.section.as_ref().is_some_and(|x| x.fmt_change.is_some()) {
            fmt_revisions::resolve_char(&mut p.mark, accept);
            if let Some(sec) = p.section.as_deref_mut() {
                fmt_revisions::resolve_section(sec, accept);
            }
        }
        // A mark can't be removed here (no neighbour to join), so it just stops being a revision.
        p.mark.ins = None;
        p.mark.del = None;
        p.touch();
    }
    fmt_revisions::resolve_containers(blocks, accept, 0);
    Ok(())
}

/// Stable identity of a deletion revision across DOCX round-trip (where per-element `w:id`
/// values are renumbered while author and date remain intact).
fn del_rev_key(doc: &wordcraft_doc::Document, rev_id: u32) -> (std::sync::Arc<str>, std::sync::Arc<str>) {
    doc.revisions
        .get(rev_id as usize)
        .map(|r| (std::sync::Arc::from(r.author.as_str()), std::sync::Arc::from(r.date.as_str())))
        .unwrap_or_else(|| (std::sync::Arc::from(""), std::sync::Arc::from(rev_id.to_string())))
}

/// Every header/footer part ID explicitly referenced by `sec`.
fn section_hf_ids(sec: &wordcraft_doc::section::SectionProps) -> [Option<u32>; 6] {
    [sec.headers.default, sec.headers.first, sec.headers.even, sec.footers.default, sec.footers.first, sec.footers.even]
}

/// Mutable reference to header/footer slot `0..6` of `sec`.
fn section_hf_slot_mut(sec: &mut wordcraft_doc::section::SectionProps, slot: usize) -> Option<&mut Option<u32>> {
    match slot {
        0 => Some(&mut sec.headers.default),
        1 => Some(&mut sec.headers.first),
        2 => Some(&mut sec.headers.even),
        3 => Some(&mut sec.footers.default),
        4 => Some(&mut sec.footers.first),
        5 => Some(&mut sec.footers.even),
        _ => None,
    }
}

/// Removes any header/footer part IDs in `candidates` that are no longer referenced by any section.
fn remove_unreferenced_hf_parts(doc: &mut wordcraft_doc::Document, candidates: &[u32]) {
    if candidates.is_empty() {
        return;
    }
    let mut referenced: std::collections::HashSet<u32> = section_hf_ids(&doc.last_section).into_iter().flatten().collect();
    for b in &doc.body {
        if let wordcraft_doc::Block::Para(p) = &**b
            && let Some(sec) = p.section.as_deref()
        {
            referenced.extend(section_hf_ids(sec).into_iter().flatten());
        }
    }
    for &id in candidates {
        if !referenced.contains(&id)
            && doc.parts.get(&id).is_some_and(|part| matches!(part.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer))
        {
            doc.parts.remove(&id);
        }
    }
}

/// Which `doc.last_section` header/footer slots (`0..6`) still match their Compare-recorded
/// removal evidence: the trailing merge group carries the recorded revision key `(author, date)`
/// AND `doc.last_section`'s current part still has the exact obsolete content fingerprint recorded
/// by Compare (so any post-Compare user edit or replacement invalidates the removal).
fn active_removed_final_hf_slots(
    doc: &wordcraft_doc::Document,
    state: Option<&crate::cmd::insert::CompareHfState>,
    group_revs: &std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>,
) -> [bool; 6] {
    let mut out = [false; 6];
    let Some(state) = state else { return out };
    let last_slots = section_hf_ids(&doc.last_section);
    let mut fp_cache: std::collections::HashMap<u32, Option<u64>> = std::collections::HashMap::new();
    for entry in &state.removed_final {
        let slot = entry.slot as usize;
        let rev_key = (entry.author.clone(), entry.date.clone());
        if slot < 6
            && group_revs.contains(&rev_key)
            && let Some(pid) = last_slots.get(slot).copied().flatten()
            && *fp_cache.entry(pid).or_insert_with(|| crate::cmd::insert::hf_part_fingerprint(doc, pid)) == Some(entry.fingerprint)
            && let Some(flag) = out.get_mut(slot)
        {
            *flag = true;
        }
    }
    out
}

/// Returns `Some(del_revs)` when `part` is a header or footer whose entire content (every
/// paragraph's runs and paragraph mark, including inside any tables) is marked deleted, collecting
/// the set of deletion `(author, date)` keys once per part so multi-group membership checks never
/// re-walk `part`. Returns `None` on the first live/unmarked paragraph or run.
fn wholly_deleted_hf_revs(
    doc: &wordcraft_doc::Document,
    part: &wordcraft_doc::Part,
) -> Option<std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>> {
    if !matches!(part.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer) || part.blocks.is_empty() {
        return None;
    }
    let mut revs: std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)> = std::collections::BTreeSet::new();
    let mut saw_para = false;
    let mut stack: Vec<&wordcraft_doc::Block> = part.blocks.iter().map(|b| &**b).collect();
    while let Some(block) = stack.pop() {
        match block {
            wordcraft_doc::Block::Para(p) => {
                saw_para = true;
                let mark_del = p.mark.del?;
                revs.insert(del_rev_key(doc, mark_del));
                for r in &p.runs {
                    let run_del = r.props.del?;
                    revs.insert(del_rev_key(doc, run_del));
                }
            }
            wordcraft_doc::Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(|b| &**b));
                    }
                }
            }
        }
    }
    saw_para.then_some(revs)
}

/// Header and footer part IDs eligible to be stripped on Accept All: parts owned exclusively by
/// sections participating in a section-break deletion in this resolution (never referenced by any
/// surviving section whose break is untouched) whose entire content is marked deleted by a
/// revision matching a deleted section break in their merge group.
fn deleted_section_hf_parts(doc: &wordcraft_doc::Document, state: Option<&crate::cmd::insert::CompareHfState>) -> (Vec<u32>, [bool; 6]) {
    let (ids, _, active_removed) = deleted_section_hf_parts_inner(doc, state);
    (ids, active_removed)
}

#[cfg(test)]
pub(super) fn deleted_section_hf_parts_with_stats(doc: &wordcraft_doc::Document) -> (Vec<u32>, usize) {
    let state = crate::cmd::insert::compare_hf_state(doc);
    let (ids, retained, _) = deleted_section_hf_parts_inner(doc, state.as_ref());
    (ids, retained)
}

fn deleted_section_hf_parts_inner(doc: &wordcraft_doc::Document, state: Option<&crate::cmd::insert::CompareHfState>) -> (Vec<u32>, usize, [bool; 6]) {
    let mut sections: Vec<(&wordcraft_doc::section::SectionProps, Option<u32>)> = Vec::new();
    for b in &doc.body {
        if let wordcraft_doc::Block::Para(p) = &**b
            && let Some(sec) = p.section.as_deref()
        {
            sections.push((sec, p.mark.del));
        }
    }
    if sections.is_empty() {
        return (Vec::new(), 0, [false; 6]);
    }
    sections.push((&doc.last_section, None));

    let total = sections.len();
    let mut protected: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut group_rev_sets: Vec<std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>> = Vec::new();
    let mut candidate_groups: std::collections::BTreeMap<u32, Vec<usize>> = std::collections::BTreeMap::new();
    let mut trailing_removed_final = [false; 6];

    let mut start = 0usize;
    while start < total {
        let mut end = start;
        while end + 1 < total && sections.get(end).is_some_and(|(_, del)| del.is_some()) {
            end += 1;
        }
        if start == end {
            // Singleton section: no adjacent break is deleted, so it unconditionally survives.
            if let Some((sec, _)) = sections.get(start) {
                protected.extend(section_hf_ids(sec).into_iter().flatten());
            }
        } else {
            let group_revs: std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)> =
                sections.get(start..end).unwrap_or_default().iter().filter_map(|(_, del)| del.map(|id| del_rev_key(doc, id))).collect();
            let last_deleted_idx = if end + 1 < total {
                // Non-final merge group: `end` carries a live break, so `end` survives.
                if let Some((sec, _)) = sections.get(end) {
                    protected.extend(section_hf_ids(sec).into_iter().flatten());
                }
                end
            } else {
                // Trailing merge group: `last_section` has no deleted section break of its own, so
                // its explicit header/footer references are retained unless the document carries
                // still-valid Compare evidence that the final slot itself is being removed with a
                // revision matching this merge group (and the part is not shared across every
                // section in the group).
                let group = sections.get(start..total).unwrap_or_default();
                let removed_final = active_removed_final_hf_slots(doc, state, &group_revs);
                trailing_removed_final = removed_final;
                if let Some((last_sec, _)) = group.last() {
                    for (slot, last_id) in section_hf_ids(last_sec).into_iter().enumerate() {
                        let Some(id) = last_id else { continue };
                        let shared_by_all = group.iter().all(|(sec, _)| section_hf_ids(sec).contains(&Some(id)));
                        let slot_marked_removed = removed_final.get(slot).copied().unwrap_or(false);
                        if shared_by_all || !slot_marked_removed {
                            protected.insert(id);
                        }
                    }
                }
                total
            };
            let group_idx = group_rev_sets.len();
            let mut any_candidate = false;
            for (sec, _) in sections.get(start..last_deleted_idx).unwrap_or_default() {
                for id in section_hf_ids(sec).into_iter().flatten() {
                    let groups = candidate_groups.entry(id).or_default();
                    if groups.last() != Some(&group_idx) {
                        groups.push(group_idx);
                    }
                    any_candidate = true;
                }
            }
            if any_candidate {
                group_rev_sets.push(group_revs);
            }
        }
        start = end + 1;
    }

    let retained_rev_keys: usize = group_rev_sets.iter().map(std::collections::BTreeSet::len).sum();
    let ids = candidate_groups
        .into_iter()
        .filter(|(id, groups)| {
            !protected.contains(id)
                && doc
                    .parts
                    .get(id)
                    .and_then(|part| wholly_deleted_hf_revs(doc, part))
                    .is_some_and(|del_revs| groups.iter().all(|&gi| group_rev_sets.get(gi).is_some_and(|revs| del_revs.is_subset(revs))))
        })
        .map(|(id, _)| id)
        .collect();
    (ids, retained_rev_keys, trailing_removed_final)
}

/// Returns `Some((author, date))` when `part` is a header or footer whose entire content (every
/// paragraph's runs and paragraph mark, including inside any tables) is marked inserted by a
/// single `(author, date)` revision key and carries no deletions; `None` otherwise (short-circuiting
/// on the first live or deleted paragraph).
fn wholly_inserted_single_rev(doc: &wordcraft_doc::Document, part: &wordcraft_doc::Part) -> Option<(std::sync::Arc<str>, std::sync::Arc<str>)> {
    if !matches!(part.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer) || part.blocks.is_empty() {
        return None;
    }
    let mut rev_key: Option<(std::sync::Arc<str>, std::sync::Arc<str>)> = None;
    let mut saw_para = false;
    let mut stack: Vec<&wordcraft_doc::Block> = part.blocks.iter().map(|b| &**b).collect();
    while let Some(block) = stack.pop() {
        match block {
            wordcraft_doc::Block::Para(p) => {
                saw_para = true;
                if p.mark.del.is_some() {
                    return None;
                }
                let mark_key = del_rev_key(doc, p.mark.ins?);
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
                    let run_key = del_rev_key(doc, r.props.ins?);
                    if rev_key.as_ref() != Some(&run_key) {
                        return None;
                    }
                }
            }
            wordcraft_doc::Block::Table(t) => {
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

/// Resolves which `(slot, part_id)` pairs currently in `doc` correspond to Compare-inserted
/// records in `entries` whose revision key is in `allowed_revs`.
///
/// Reconciles carrier break ordinals across structural edits (e.g. `layout.break` splits inserted
/// before or inside a carrier section) by matching distinct wholly-inserted parts on content
/// fingerprint and revision key while respecting recorded `native_before` / `native_after` twin
/// counts so pre-existing native wholly-inserted headers are never stripped.
fn resolve_compare_inserted_pids(
    doc: &wordcraft_doc::Document,
    entries: &[crate::cmd::insert::InsertedHfSlot],
    allowed_revs: &std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)>,
    only_staged_deleted: bool,
) -> [std::collections::HashSet<u32>; 6] {
    let mut verified: [std::collections::HashSet<u32>; 6] = std::array::from_fn(|_| std::collections::HashSet::new());
    if entries.is_empty() || allowed_revs.is_empty() {
        return verified;
    }

    // Collect body section breaks in document order (ordinal -> (is_deleted, slots)).
    let mut break_info: Vec<(bool, [Option<u32>; 6])> = Vec::new();
    for b in &doc.body {
        if let wordcraft_doc::Block::Para(p) = &**b
            && let Some(sec) = p.section.as_deref()
        {
            break_info.push((p.mark.del.is_some(), section_hf_ids(sec)));
        }
    }
    let last_slots = section_hf_ids(&doc.last_section);

    type EntryKey = (u8, std::sync::Arc<str>, std::sync::Arc<str>, u64);
    let mut active_slots = [false; 6];
    let mut groups: std::collections::HashMap<EntryKey, Vec<&crate::cmd::insert::InsertedHfSlot>> = std::collections::HashMap::new();
    for entry in entries {
        let slot = entry.slot as usize;
        if slot >= 6 {
            continue;
        }
        let rev_key = (entry.author.clone(), entry.date.clone());
        if !allowed_revs.contains(&rev_key) {
            continue;
        }
        if only_staged_deleted && !entry.staged_on_deleted_break && !entry.sec.and_then(|ord| break_info.get(ord)).is_some_and(|(is_del, _)| *is_del)
        {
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

    // Scan document carriers once, caching per-part revision and fingerprint checks so each
    // distinct part ID is traversed at most once.
    let mut rev_cache: std::collections::HashMap<u32, Option<(std::sync::Arc<str>, std::sync::Arc<str>)>> = std::collections::HashMap::new();
    let mut fp_cache: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    // Per key: distinct matching part IDs in document order of first appearance.
    let mut key_pids: std::collections::HashMap<EntryKey, Vec<u32>> = std::collections::HashMap::new();
    let mut key_pid_seen: std::collections::HashSet<(EntryKey, u32)> = std::collections::HashSet::new();
    // Per `(slot, pid)`: all carrier ordinals (`Some(ord)` or `None` for `last_section`) referencing it.
    let mut pid_carriers: std::collections::HashMap<(u8, u32), Vec<Option<usize>>> = std::collections::HashMap::new();

    let mut visit_carrier = |carrier: Option<usize>, is_del_break: bool, slots: [Option<u32>; 6]| {
        if only_staged_deleted && !is_del_break {
            return;
        }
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
            let Some(fp) = (match fp_cache.entry(pid) {
                std::collections::hash_map::Entry::Occupied(o) => Some(*o.get()),
                std::collections::hash_map::Entry::Vacant(v) => crate::cmd::insert::hf_part_fingerprint(doc, pid).map(|f| *v.insert(f)),
            }) else {
                continue;
            };
            let key: EntryKey = (slot as u8, rev_key.0, rev_key.1, fp);
            if !groups.contains_key(&key) {
                continue;
            }
            pid_carriers.entry((slot as u8, pid)).or_default().push(carrier);
            if key_pid_seen.insert((key.clone(), pid)) {
                key_pids.entry(key).or_default().push(pid);
            }
        }
    };

    for (ord, &(is_del, slots)) in break_info.iter().enumerate() {
        visit_carrier(Some(ord), is_del, slots);
    }
    visit_carrier(None, false, last_slots);

    let carrier_pid = |sec: Option<usize>, slot: usize| -> Option<u32> {
        match sec {
            None => last_slots.get(slot).copied().flatten(),
            Some(ord) => break_info.get(ord).and_then(|(_, slots)| slots.get(slot).copied().flatten()),
        }
    };

    for (key, group_entries) in groups {
        let slot = key.0 as usize;
        let Some(pids) = key_pids.get(&key) else { continue };
        if pids.is_empty() {
            continue;
        }
        let has_native_twins = group_entries.iter().any(|e| e.native_before > 0 || e.native_after > 0);
        if !has_native_twins {
            if pids.len() <= group_entries.len() {
                if let Some(dst) = verified.get_mut(slot) {
                    dst.extend(pids.iter().copied());
                }
            } else {
                // More distinct matching parts than recorded Compare entries: prefer exact ordinal
                // matches, then closest carrier ordinals, capped at `group_entries.len()`.
                let pid_set: std::collections::HashSet<u32> = pids.iter().copied().collect();
                let mut picked: std::collections::HashSet<u32> = std::collections::HashSet::new();
                for entry in &group_entries {
                    if let Some(pid) = carrier_pid(entry.sec, slot)
                        && pid_set.contains(&pid)
                    {
                        picked.insert(pid);
                    }
                }
                if picked.len() < group_entries.len() {
                    let mut candidates: Vec<(usize, u32)> = pids
                        .iter()
                        .copied()
                        .filter(|pid| !picked.contains(pid))
                        .map(|pid| {
                            let carriers = pid_carriers.get(&(key.0, pid));
                            let min_dist = group_entries
                                .iter()
                                .map(|e| {
                                    let target = e.sec.unwrap_or(break_info.len());
                                    carriers
                                        .and_then(|cs| cs.iter().map(|c| c.unwrap_or(break_info.len()).abs_diff(target)).min())
                                        .unwrap_or(usize::MAX)
                                })
                                .min()
                                .unwrap_or(usize::MAX);
                            (min_dist, pid)
                        })
                        .collect();
                    candidates.sort_unstable();
                    for (_, pid) in candidates.into_iter().take(group_entries.len().saturating_sub(picked.len())) {
                        picked.insert(pid);
                    }
                }
                if let Some(dst) = verified.get_mut(slot) {
                    dst.extend(picked);
                }
            }
        } else {
            // Coincidental native twin(s) existed at Compare time: never clear a native part.
            let max_native = group_entries.iter().map(|e| e.native_before.saturating_add(e.native_after)).max().unwrap_or(0);
            if pids.len() <= max_native {
                continue;
            }
            if pids.len() <= max_native.saturating_add(group_entries.len()) {
                for entry in &group_entries {
                    if pids.len() > entry.native_before.saturating_add(entry.native_after) {
                        let start = entry.native_before;
                        let end = pids.len().saturating_sub(entry.native_after);
                        if start < end
                            && let Some(slice) = pids.get(start..end)
                            && let Some(dst) = verified.get_mut(slot)
                        {
                            dst.extend(slice.iter().copied());
                        }
                    }
                }
            } else {
                // Ambiguous extra parts alongside native twins: only clear exact recorded ordinals.
                let pid_set: std::collections::HashSet<u32> = pids.iter().copied().collect();
                for entry in &group_entries {
                    if let Some(pid) = carrier_pid(entry.sec, slot)
                        && pid_set.contains(&pid)
                        && let Some(dst) = verified.get_mut(slot)
                    {
                        dst.insert(pid);
                    }
                }
            }
        }
    }

    verified
}

/// Strips header/footer slots that Compare explicitly inserted (recorded in [`CompareHfState`])
/// during Reject All, leaving ordinary tracked insertions inside pre-existing explicit headers
/// intact to be resolved in place. Reconciles carrier break ordinals across structural edits (such
/// as `layout.break` splits) while requiring a matching tracked section break in `doc.body`, an
/// intact Compare content fingerprint, and wholly-inserted content by that revision; any part left
/// unreferenced is removed from `doc.parts`.
fn resolve_inserted_hf_slots(doc: &mut wordcraft_doc::Document, state: Option<&crate::cmd::insert::CompareHfState>) {
    let Some(state) = state else { return };
    if state.inserted.is_empty() {
        return;
    }
    let mut section_revs: std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)> = std::collections::BTreeSet::new();
    for b in &doc.body {
        if let wordcraft_doc::Block::Para(p) = &**b
            && p.section.is_some()
        {
            if let Some(id) = p.mark.del {
                section_revs.insert(del_rev_key(doc, id));
            }
            if let Some(id) = p.mark.ins {
                section_revs.insert(del_rev_key(doc, id));
            }
        }
    }
    if section_revs.is_empty() {
        return;
    }

    let verified = resolve_compare_inserted_pids(doc, &state.inserted, &section_revs, false);
    if verified.iter().all(std::collections::HashSet::is_empty) {
        return;
    }

    let mut cleared_ids: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for (slot, pids) in verified.iter().enumerate() {
        if pids.is_empty() {
            continue;
        }
        if let Some(dst) = section_hf_slot_mut(&mut doc.last_section, slot)
            && let Some(pid) = *dst
            && pids.contains(&pid)
        {
            *dst = None;
            cleared_ids.insert(pid);
        }
    }
    for blk in &mut doc.body {
        let has_match = matches!(
            &**blk,
            wordcraft_doc::Block::Para(p)
                if p.section.as_deref().is_some_and(|sec| {
                    section_hf_ids(sec)
                        .into_iter()
                        .enumerate()
                        .any(|(slot, pid)| pid.is_some_and(|id| verified.get(slot).is_some_and(|s| s.contains(&id))))
                })
        );
        if !has_match {
            continue;
        }
        if let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(blk)
            && let Some(sec) = p.section.as_deref_mut()
        {
            let mut touched = false;
            for (slot, pids) in verified.iter().enumerate() {
                if pids.is_empty() {
                    continue;
                }
                if let Some(dst) = section_hf_slot_mut(sec, slot)
                    && let Some(pid) = *dst
                    && pids.contains(&pid)
                {
                    *dst = None;
                    cleared_ids.insert(pid);
                    touched = true;
                }
            }
            if touched {
                p.touch();
            }
        }
    }
    let cleared_vec: Vec<u32> = cleared_ids.into_iter().collect();
    remove_unreferenced_hf_parts(doc, &cleared_vec);
}

/// Resolves `doc.last_section` header/footer slots whose Compare removal evidence (`active_removed`,
/// validated against `doc.last_section`'s content fingerprint before header stripping) still holds
/// during Accept All.
///
/// If a Compare-staged wholly-inserted gained final part sits on a deleted break in the trailing
/// merge group, installs it onto `doc.last_section` (so it wins over any intervening deleted
/// section's protected shared header/footer reference); otherwise clears the obsolete reference on
/// `doc.last_section` so a shared part retained by another surviving section does not linger on
/// the final section or shadow an inherited/surviving header. When a final slot's removal evidence
/// was invalidated (e.g. the user edited the final header after Compare), preserves the edited
/// header and discards any obsolete Compare-staged part sitting on a trailing deleted break so it
/// never leaks as an orphaned part.
fn resolve_removed_final_hf_slots(doc: &mut wordcraft_doc::Document, state: Option<&crate::cmd::insert::CompareHfState>, active_removed: [bool; 6]) {
    let Some(state) = state else {
        return;
    };
    let mut break_indices: Vec<(usize, usize)> = Vec::new();
    for (idx, b) in doc.body.iter().enumerate() {
        if matches!(&**b, wordcraft_doc::Block::Para(p) if p.section.is_some()) {
            let ord = break_indices.len();
            break_indices.push((idx, ord));
        }
    }
    let mut trailing_secs: Vec<(usize, usize, [Option<u32>; 6])> = Vec::new();
    let mut group_revs: std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)> = std::collections::BTreeSet::new();
    for &(body_idx, ord) in break_indices.iter().rev() {
        let Some(wordcraft_doc::Block::Para(p)) = doc.body.get(body_idx).map(|b| &**b) else { continue };
        let Some(sec) = p.section.as_deref() else { continue };
        let Some(del_id) = p.mark.del else { break };
        group_revs.insert(del_rev_key(doc, del_id));
        trailing_secs.push((body_idx, ord, section_hf_ids(sec)));
    }
    if trailing_secs.is_empty() {
        return;
    }

    let verified_staged = resolve_compare_inserted_pids(doc, &state.inserted, &group_revs, true);
    let is_compare_staged = |slot: usize, pid: u32| -> bool { verified_staged.get(slot).is_some_and(|s| s.contains(&pid)) };

    let mut replacements: [Option<u32>; 6] = [None; 6];
    let mut cleared_ids: Vec<u32> = Vec::new();
    let mut drop_staged: Vec<(usize, usize, u32)> = Vec::new();

    for (slot, flag) in active_removed.into_iter().enumerate() {
        if flag {
            for &(_, _, slots) in &trailing_secs {
                if let Some(pid) = slots.get(slot).copied().flatten()
                    && is_compare_staged(slot, pid)
                {
                    if let Some(dst) = replacements.get_mut(slot) {
                        *dst = Some(pid);
                    }
                    break;
                }
            }
        } else {
            // The final slot was edited/invalidated: discard any obsolete Compare-staged part on a
            // trailing deleted break so accepting the break doesn't orphan it in `doc.parts`.
            for &(body_idx, _, slots) in &trailing_secs {
                if let Some(pid) = slots.get(slot).copied().flatten()
                    && is_compare_staged(slot, pid)
                {
                    drop_staged.push((body_idx, slot, pid));
                }
            }
        }
    }

    for (body_idx, slot, pid) in drop_staged {
        if let Some(blk) = doc.body.get_mut(body_idx)
            && let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(blk)
            && let Some(sec) = p.section.as_deref_mut()
            && let Some(dst) = section_hf_slot_mut(sec, slot)
            && *dst == Some(pid)
        {
            *dst = None;
            p.touch();
            cleared_ids.push(pid);
        }
    }

    let targets = [
        &mut doc.last_section.headers.default,
        &mut doc.last_section.headers.first,
        &mut doc.last_section.headers.even,
        &mut doc.last_section.footers.default,
        &mut doc.last_section.footers.first,
        &mut doc.last_section.footers.even,
    ];
    for ((dst, flag), new_id) in targets.into_iter().zip(active_removed).zip(replacements) {
        if !flag {
            continue;
        }
        if let Some(old_id) = *dst
            && new_id != Some(old_id)
        {
            cleared_ids.push(old_id);
        }
        *dst = new_id;
    }
    remove_unreferenced_hf_parts(doc, &cleared_ids);
}

/// Byte offset after resolving the runs in the endpoint's original paragraph.
fn resolved_offset(s: &Session, end: &Pos, accept: bool) -> usize {
    let Some(para) = s.doc.para_at(end) else { return end.off };
    let removed: usize = para
        .run_ranges()
        .filter(|(_, c)| if accept { c.del.is_some() } else { c.ins.is_some() })
        .map(|(range, _)| end.off.min(range.end).saturating_sub(range.start))
        .sum();
    end.off - removed
}

/// The next paragraph has moved into `path` (empty removal) or been appended to its surviving
/// prefix (join). Later siblings, including a table containing an endpoint, shift one block back.
fn remap_after_middle_paragraph(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path, prefix_len: usize, offsets: &mut [usize; 2]) {
    let depth = path.parent().len();
    for (end, offset) in [&mut s.sel.anchor, &mut s.sel.focus].into_iter().zip(offsets) {
        if end.story != story || !end.path.0.starts_with(path.parent()) {
            continue;
        }
        let Some(&block) = end.path.0.get(depth) else { continue };
        if block as usize > path.last() {
            let mut dest = end.path.clone();
            dest.0[depth] -= 1;
            // An endpoint in a terminal paragraph removed earlier still uses terminal clamping.
            if s.doc.para(story, &dest).is_none() {
                continue;
            }
            if &dest == path {
                *offset = offset.saturating_add(prefix_len);
            }
            end.path = dest;
        } else if &end.path == path {
            *offset = (*offset).min(prefix_len);
        } else {
            continue;
        }
        end.off = *offset;
    }
}

/// An empty paragraph at `path` (trailing or immediately before a table) was removed whole.
/// Endpoints inside `path` move to the end of the preceding paragraph; later siblings (including
/// a following table and any endpoints inside its cells) shift one block back.
fn remap_after_removed_para(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path, accept: bool, offsets: &mut [usize; 2]) {
    let depth = path.parent().len();
    let prev_path = path.with_last(path.last().saturating_sub(1));
    let prev_end_off =
        s.doc.para(story, &prev_path).map(|p| resolved_offset(s, &Pos { story, path: prev_path.clone(), off: p.len() }, accept)).unwrap_or(0);
    for (end, offset) in [&mut s.sel.anchor, &mut s.sel.focus].into_iter().zip(offsets) {
        if end.story != story || !end.path.0.starts_with(path.parent()) {
            continue;
        }
        let Some(&block) = end.path.0.get(depth) else { continue };
        if block as usize > path.last() {
            let mut dest = end.path.clone();
            dest.0[depth] -= 1;
            if s.doc.para(story, &dest).is_none() {
                continue;
            }
            end.path = dest;
            end.off = *offset;
        } else if &end.path == path {
            end.path = prev_path.clone();
            *offset = prev_end_off;
            end.off = prev_end_off;
        }
    }
}

fn resolve_all(s: &mut Session, accept: bool) -> CmdResult {
    let compare_state = crate::cmd::insert::compare_hf_state(&s.doc);
    let compare_sep_revs: std::collections::BTreeSet<(std::sync::Arc<str>, std::sync::Arc<str>)> = compare_state
        .as_ref()
        .map(|st| st.sep_revs.iter().map(|r| (std::sync::Arc::clone(&r.author), std::sync::Arc::clone(&r.date))).collect())
        .unwrap_or_default();
    if accept {
        let (strip_hf, active_removed) = deleted_section_hf_parts(&s.doc, compare_state.as_ref());
        crate::cmd::insert::strip_headers(&mut s.doc, &strip_hf);
        resolve_removed_final_hf_slots(&mut s.doc, compare_state.as_ref(), active_removed);
    } else {
        resolve_inserted_hf_slots(&mut s.doc, compare_state.as_ref());
    }
    crate::cmd::insert::clear_compare_hf_state(&mut s.doc);
    let mut offsets = [&s.sel.anchor, &s.sel.focus].map(|end| resolved_offset(s, end, accept));
    s.sel.anchor.off = offsets[0];
    s.sel.focus.off = offsets[1];
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    let sep_revs_ref = (!compare_sep_revs.is_empty()).then_some(&compare_sep_revs);
    for st in stories {
        for path in s.doc.para_paths(st).into_iter().rev() {
            let len = s.doc.para(st, &path).map(|p| p.len()).unwrap_or(0);
            match resolve_para(s, st, &path, (0, len), (true, true), accept, sep_revs_ref)? {
                ParaResolution::Joined(prefix_len) => {
                    remap_after_middle_paragraph(s, st, &path, prefix_len, &mut offsets);
                }
                ParaResolution::RemovedEmpty => {
                    remap_after_removed_para(s, st, &path, accept, &mut offsets);
                }
                ParaResolution::Unchanged => {}
            }
        }
    }
    // Tables, rows, cells, sections and style definitions.
    fmt_revisions::resolve_containers(&mut s.doc.body, accept, 0);
    for part in s.doc.parts.values_mut() {
        fmt_revisions::resolve_containers(&mut part.blocks, accept, 0);
    }
    fmt_revisions::resolve_section(&mut s.doc.last_section, accept);
    if s.doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        for st in &mut std::sync::Arc::make_mut(&mut s.doc.styles).styles {
            fmt_revisions::resolve_style(st, accept);
        }
    }
    // The note separators are block lists of their own, not stories; they must not keep ids of
    // revisions that are about to be dropped.
    for sep in [&mut s.doc.footnote_separators, &mut s.doc.endnote_separators] {
        for blocks in [&mut sep.separator, &mut sep.continuation_separator, &mut sep.continuation_notice].into_iter().flatten() {
            resolve_loose_blocks(blocks, accept)?;
        }
    }
    // Keep revision entries still referenced by surviving stories or metadata (e.g., Ruby or
    // content-control run properties) and compact/remap the table; clear it directly when none
    // survive.
    retain_referenced_revisions(&mut s.doc);
    s.clamp_selection();
    sel_result(s)
}

fn lookup_rev(idx: u32, remap: &[Option<u32>]) -> Option<u32> {
    remap.get(idx as usize).copied().flatten()
}

fn remap_opt_rev(slot: &mut Option<u32>, remap: &[Option<u32>]) -> bool {
    let Some(old) = *slot else { return false };
    let next = lookup_rev(old, remap);
    if next != *slot {
        *slot = next;
        true
    } else {
        false
    }
}

fn step_prop_change<'a, T>(
    slot: &'a mut Option<Box<wordcraft_doc::props::PropChange<T>>>,
    remap: &[Option<u32>],
    changed: &mut bool,
) -> Option<&'a mut T> {
    let old = slot.as_ref()?.rev;
    let Some(new) = lookup_rev(old, remap) else {
        *slot = None;
        *changed = true;
        return None;
    };
    let ch = slot.as_deref_mut()?;
    if ch.rev != new {
        ch.rev = new;
        *changed = true;
    }
    Some(&mut ch.old)
}

fn collect_char(mut c: &wordcraft_doc::CharProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(i) = c.ins {
            f(i);
        }
        if let Some(i) = c.del {
            f(i);
        }
        let Some(ch) = c.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        c = &ch.old;
    }
}

fn remap_char(mut c: &mut wordcraft_doc::CharProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        changed |= remap_opt_rev(&mut c.ins, remap);
        changed |= remap_opt_rev(&mut c.del, remap);
        let Some(old) = step_prop_change(&mut c.fmt_change, remap, &mut changed) else { break };
        c = old;
    }
    changed
}

fn collect_para_props(mut p: &wordcraft_doc::ParaProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(nc) = p.num_change.as_deref() {
            f(nc.rev);
        }
        let Some(ch) = p.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        p = &ch.old;
    }
}

fn remap_para_props(mut p: &mut wordcraft_doc::ParaProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        if let Some(old) = p.num_change.as_deref().map(|nc| nc.rev) {
            match lookup_rev(old, remap) {
                Some(new) => {
                    if let Some(nc) = p.num_change.as_deref_mut()
                        && nc.rev != new
                    {
                        nc.rev = new;
                        changed = true;
                    }
                }
                None => {
                    p.num_change = None;
                    changed = true;
                }
            }
        }
        let Some(old) = step_prop_change(&mut p.fmt_change, remap, &mut changed) else { break };
        p = old;
    }
    changed
}

fn collect_section(mut s: &wordcraft_doc::SectionProps, f: &mut impl FnMut(u32) -> bool) {
    while let Some(ch) = s.fmt_change.as_deref() {
        if !f(ch.rev) {
            break;
        }
        s = &ch.old;
    }
}

fn remap_section(mut s: &mut wordcraft_doc::SectionProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    while let Some(old) = step_prop_change(&mut s.fmt_change, remap, &mut changed) {
        s = old;
    }
    changed
}

fn collect_table_props(mut t: &wordcraft_doc::props::TableProps, f: &mut impl FnMut(u32) -> bool) {
    while let Some(ch) = t.fmt_change.as_deref() {
        if !f(ch.rev) {
            break;
        }
        t = &ch.old;
    }
}

fn remap_table_props(mut t: &mut wordcraft_doc::props::TableProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    while let Some(old) = step_prop_change(&mut t.fmt_change, remap, &mut changed) {
        t = old;
    }
    changed
}

fn collect_row_props(mut r: &wordcraft_doc::props::RowProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(ex) = r.exceptions.as_deref() {
            collect_table_props(ex, f);
        }
        let Some(ch) = r.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        r = &ch.old;
    }
}

fn remap_row_props(mut r: &mut wordcraft_doc::props::RowProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        if let Some(ex) = r.exceptions.as_deref_mut() {
            changed |= remap_table_props(ex, remap);
        }
        let Some(old) = step_prop_change(&mut r.fmt_change, remap, &mut changed) else { break };
        r = old;
    }
    changed
}

fn collect_cell_props(mut c: &wordcraft_doc::props::CellProps, f: &mut impl FnMut(u32) -> bool) {
    while let Some(ch) = c.fmt_change.as_deref() {
        if !f(ch.rev) {
            break;
        }
        c = &ch.old;
    }
}

fn remap_cell_props(mut c: &mut wordcraft_doc::props::CellProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    while let Some(old) = step_prop_change(&mut c.fmt_change, remap, &mut changed) {
        c = old;
    }
    changed
}

fn collect_leaf_object(obj: &InlineObject, f: &mut impl FnMut(u32) -> bool) {
    match obj {
        InlineObject::Ruby { props, .. } => collect_char(props, f),
        InlineObject::ControlStart { control } => {
            if let Some(rp) = &control.run_props {
                collect_char(rp, f);
            }
        }
        _ => {}
    }
}

fn collect_object(obj: &InlineObject, f: &mut impl FnMut(u32) -> bool) {
    let InlineObject::Group { children, .. } = obj else {
        collect_leaf_object(obj, f);
        return;
    };
    let mut stack = Vec::new();
    let mut cur = children.as_slice();
    loop {
        for ch in cur {
            match &ch.obj {
                InlineObject::Group { children: inner, .. } => {
                    if !inner.is_empty() {
                        stack.push(inner.as_slice());
                    }
                }
                other => collect_leaf_object(other, f),
            }
        }
        let Some(next) = stack.pop() else { break };
        cur = next;
    }
}

fn remap_leaf_object(obj: &mut InlineObject, remap: &[Option<u32>]) -> bool {
    match obj {
        InlineObject::Ruby { props, .. } => remap_char(props, remap),
        InlineObject::ControlStart { control } => control.run_props.as_mut().is_some_and(|rp| remap_char(rp, remap)),
        _ => false,
    }
}

fn remap_object(obj: &mut InlineObject, remap: &[Option<u32>]) -> bool {
    let InlineObject::Group { children, .. } = obj else {
        return remap_leaf_object(obj, remap);
    };
    let mut changed = false;
    let mut stack = Vec::new();
    let mut cur = children.as_mut_slice();
    loop {
        for ch in cur {
            match &mut ch.obj {
                InlineObject::Group { children: inner, .. } => {
                    if !inner.is_empty() {
                        stack.push(inner.as_mut_slice());
                    }
                }
                other => changed |= remap_leaf_object(other, remap),
            }
        }
        let Some(next) = stack.pop() else { break };
        cur = next;
    }
    changed
}

fn collect_controls(wrap: &wordcraft_doc::ControlWrap, f: &mut impl FnMut(u32) -> bool) {
    for c in &wrap.open {
        if let Some(rp) = &c.run_props {
            collect_char(rp, f);
        }
    }
}

fn remap_controls(wrap: &mut wordcraft_doc::ControlWrap, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    for c in &mut wrap.open {
        if let Some(rp) = &mut c.run_props {
            changed |= remap_char(rp, remap);
        }
    }
    changed
}

fn collect_para(p: &Paragraph, f: &mut impl FnMut(u32) -> bool) {
    collect_para_props(&p.props, f);
    for r in &p.runs {
        collect_char(&r.props, f);
    }
    collect_char(&p.mark, f);
    if let Some(sec) = p.section.as_deref() {
        collect_section(sec, f);
    }
    for obj in &p.objects {
        collect_object(obj, f);
    }
}

fn collect_table(table: &wordcraft_doc::table::Table, f: &mut impl FnMut(u32) -> bool) {
    let mut stack = Vec::new();
    let mut cur = table;
    loop {
        collect_table_props(&cur.props, f);
        collect_controls(&cur.controls, f);
        for row in &cur.rows {
            collect_row_props(&row.props, f);
            collect_controls(&row.controls, f);
            for cell in &row.cells {
                collect_cell_props(&cell.props, f);
                collect_controls(&cell.controls, f);
                for b in &cell.blocks {
                    match b.as_ref() {
                        wordcraft_doc::Block::Para(p) => collect_para(p, f),
                        wordcraft_doc::Block::Table(nested) => stack.push(nested),
                    }
                }
            }
        }
        let Some(next) = stack.pop() else { break };
        cur = next;
    }
}

fn collect_block(block: &wordcraft_doc::Block, f: &mut impl FnMut(u32) -> bool) {
    match block {
        wordcraft_doc::Block::Para(p) => collect_para(p, f),
        wordcraft_doc::Block::Table(t) => collect_table(t, f),
    }
}

fn collect_blocks(blocks: &wordcraft_doc::Blocks, f: &mut impl FnMut(u32) -> bool) {
    for b in blocks {
        collect_block(b, f);
    }
}

fn block_needs_rewrite(block: &wordcraft_doc::Block, remap: &[Option<u32>]) -> bool {
    let mut needs = false;
    collect_block(block, &mut |idx| {
        let next = lookup_rev(idx, remap);
        if next != Some(idx) {
            needs = true;
        }
        next.is_some()
    });
    needs
}

fn remap_blocks(blocks: &mut wordcraft_doc::Blocks, remap: &[Option<u32>]) {
    let mut stack: Vec<&mut std::sync::Arc<wordcraft_doc::Block>> = blocks.iter_mut().collect();
    while let Some(arc_b) = stack.pop() {
        if !block_needs_rewrite(arc_b, remap) {
            continue;
        }
        match std::sync::Arc::make_mut(arc_b) {
            wordcraft_doc::Block::Para(p) => {
                let mut changed = remap_para_props(&mut p.props, remap);
                for r in &mut p.runs {
                    changed |= remap_char(&mut r.props, remap);
                }
                changed |= remap_char(&mut p.mark, remap);
                if let Some(sec) = p.section.as_deref_mut() {
                    changed |= remap_section(sec, remap);
                }
                for obj in &mut p.objects {
                    changed |= remap_object(obj, remap);
                }
                if changed {
                    p.touch();
                }
            }
            wordcraft_doc::Block::Table(t) => {
                remap_table_props(&mut t.props, remap);
                remap_controls(&mut t.controls, remap);
                for row in &mut t.rows {
                    remap_row_props(&mut row.props, remap);
                    remap_controls(&mut row.controls, remap);
                    for cell in &mut row.cells {
                        remap_cell_props(&mut cell.props, remap);
                        remap_controls(&mut cell.controls, remap);
                        stack.extend(cell.blocks.iter_mut());
                    }
                }
            }
        }
    }
}

fn collect_styles(styles: &wordcraft_doc::styles::StyleSheet, f: &mut impl FnMut(u32) -> bool) {
    collect_char(&styles.default_chr, f);
    collect_para_props(&styles.default_para, f);
    for st in &styles.styles {
        collect_para_props(&st.para, f);
        collect_char(&st.chr, f);
        if let Some(ch) = st.para_change.as_deref()
            && f(ch.rev)
        {
            collect_para_props(&ch.old, f);
        }
        if let Some(ch) = st.chr_change.as_deref()
            && f(ch.rev)
        {
            collect_char(&ch.old, f);
        }
        if let Some(tbl) = &st.table {
            for c in [&tbl.header_chr, &tbl.band_chr, &tbl.first_col_chr, &tbl.total_chr, &tbl.last_col_chr, &tbl.col_band_chr] {
                collect_char(c, f);
            }
            for pf in tbl.regions.values() {
                collect_char(&pf.chr, f);
            }
        }
    }
}

fn remap_styles(styles: &mut std::sync::Arc<wordcraft_doc::styles::StyleSheet>, remap: &[Option<u32>]) {
    let mut needs = false;
    collect_styles(styles, &mut |idx| {
        let next = lookup_rev(idx, remap);
        if next != Some(idx) {
            needs = true;
        }
        next.is_some()
    });
    if !needs {
        return;
    }
    let styles = std::sync::Arc::make_mut(styles);
    remap_char(&mut styles.default_chr, remap);
    remap_para_props(&mut styles.default_para, remap);
    for st in &mut styles.styles {
        remap_para_props(&mut st.para, remap);
        remap_char(&mut st.chr, remap);
        let mut dummy = false;
        if let Some(old) = step_prop_change(&mut st.para_change, remap, &mut dummy) {
            remap_para_props(old, remap);
        }
        if let Some(old) = step_prop_change(&mut st.chr_change, remap, &mut dummy) {
            remap_char(old, remap);
        }
        if let Some(tbl) = &mut st.table {
            for c in
                [&mut tbl.header_chr, &mut tbl.band_chr, &mut tbl.first_col_chr, &mut tbl.total_chr, &mut tbl.last_col_chr, &mut tbl.col_band_chr]
            {
                remap_char(c, remap);
            }
            for pf in tbl.regions.values_mut() {
                remap_char(&mut pf.chr, remap);
            }
        }
    }
}

fn collect_numbering(numbering: &wordcraft_doc::numbering::Numbering, f: &mut impl FnMut(u32) -> bool) {
    for abs in &numbering.abstracts {
        for lvl in &abs.levels {
            collect_char(&lvl.chr, f);
        }
    }
    for num in &numbering.nums {
        for (_, lvl) in &num.level_overrides {
            collect_char(&lvl.chr, f);
        }
    }
}

fn remap_numbering(numbering: &mut std::sync::Arc<wordcraft_doc::numbering::Numbering>, remap: &[Option<u32>]) {
    let mut needs = false;
    collect_numbering(numbering, &mut |idx| {
        let next = lookup_rev(idx, remap);
        if next != Some(idx) {
            needs = true;
        }
        next.is_some()
    });
    if !needs {
        return;
    }
    let numbering = std::sync::Arc::make_mut(numbering);
    for abs in &mut numbering.abstracts {
        for lvl in &mut abs.levels {
            remap_char(&mut lvl.chr, remap);
        }
    }
    for num in &mut numbering.nums {
        for (_, lvl) in &mut num.level_overrides {
            remap_char(&mut lvl.chr, remap);
        }
    }
}

fn collect_doc_revisions(doc: &wordcraft_doc::Document, f: &mut impl FnMut(u32) -> bool) {
    collect_blocks(&doc.body, f);
    collect_section(&doc.last_section, f);
    for part in doc.parts.values() {
        collect_blocks(&part.blocks, f);
    }
    for sep in [&doc.footnote_separators, &doc.endnote_separators] {
        for blocks in [&sep.separator, &sep.continuation_separator, &sep.continuation_notice].into_iter().flatten() {
            collect_blocks(blocks, f);
        }
    }
    for bb in &doc.glossary {
        collect_blocks(&bb.blocks, f);
    }
    collect_styles(&doc.styles, f);
    collect_numbering(&doc.numbering, f);
}

fn rewrite_doc_revisions(doc: &mut wordcraft_doc::Document, remap: &[Option<u32>]) {
    remap_blocks(&mut doc.body, remap);
    remap_section(&mut doc.last_section, remap);
    for part in doc.parts.values_mut() {
        remap_blocks(&mut part.blocks, remap);
    }
    for sep in [&mut doc.footnote_separators, &mut doc.endnote_separators] {
        for blocks in [&mut sep.separator, &mut sep.continuation_separator, &mut sep.continuation_notice].into_iter().flatten() {
            remap_blocks(blocks, remap);
        }
    }
    for bb in &mut doc.glossary {
        remap_blocks(&mut bb.blocks, remap);
    }
    remap_styles(&mut doc.styles, remap);
    remap_numbering(&mut doc.numbering, remap);
}

/// Retain only revision entries still referenced by `doc`, compacting `doc.revisions` and remapping
/// surviving references (or clearing invalid out-of-bounds ones). On the common path with no
/// surviving references, the walk avoids heap allocation for paragraphs, non-nested tables, and
/// non-nested inline objects (an iterative stack allocates only for tables inside tables or groups
/// inside groups), `BTreeSet::new()` never allocates, and `doc.revisions.clear()` runs directly
/// without allocating `remap`/`kept` or running the rewrite pass.
fn retain_referenced_revisions(doc: &mut wordcraft_doc::Document) {
    let old_len = doc.revisions.len();
    let mut used = std::collections::BTreeSet::new();
    let mut has_invalid = false;
    // The callback returns whether the visited index is valid; PropChange walkers stop descending
    // into `ch.old` when an outer `ch.rev` is out of bounds because `step_prop_change` discards the
    // whole outer PropChange (including any nested indices buried inside it). That keeps the table
    // at its exact fixed point in a single pass.
    collect_doc_revisions(doc, &mut |idx| {
        if (idx as usize) < old_len {
            used.insert(idx);
            true
        } else {
            has_invalid = true;
            false
        }
    });
    if used.is_empty() && !has_invalid {
        doc.revisions.clear();
        return;
    }
    if !has_invalid && used.len() == old_len {
        return;
    }
    let mut remap = vec![None; old_len];
    let mut kept = Vec::with_capacity(used.len());
    let mut needs_rewrite = has_invalid;
    for old in used {
        let new = kept.len() as u32;
        remap[old as usize] = Some(new);
        if new != old {
            needs_rewrite = true;
        }
        kept.push(doc.revisions[old as usize].clone());
    }
    doc.revisions = kept;
    if needs_rewrite {
        rewrite_doc_revisions(doc, &remap);
    }
}

/// Accept or Reject All; with `stopTracking`, Track Changes is turned off as well.
pub(super) fn resolve_all_then(s: &mut Session, v: &Value, accept: bool) -> CmdResult {
    let out = resolve_all(s, accept)?;
    if p::bool(v, "stopTracking") == Some(true) {
        s.doc.settings.track_changes = false;
    }
    Ok(out)
}

/// Accept or Reject at the selection; with `next`, the next change is selected afterwards.
pub(super) fn resolve_sel_then(s: &mut Session, v: &Value, accept: bool) -> CmdResult {
    resolve_sel(s, accept, p::bool(v, "next") == Some(true))
}

/// The span of the tracked change around `off` in `p`: its run, joined across the comment anchors
/// that split one revision's text into several runs.
fn revision_span(p: &Paragraph, off: usize) -> Option<std::ops::Range<usize>> {
    let runs: Vec<_> = p.run_ranges().collect();
    let i = runs.iter().position(|(r, c)| r.start <= off && off <= r.end && (c.ins.is_some() || c.del.is_some() || c.fmt_change.is_some()))?;
    let (mut start, mut end) = (runs[i].0.start, runs[i].0.end);
    let key = (runs[i].1.ins, runs[i].1.del);
    if key == (None, None) {
        return Some(start..end);
    }
    // Comment anchors split a revision's text into several runs; the revision goes on past them.
    let is_anchor = |k: usize| matches!(p.object_at(runs[k].0.start), Some(InlineObject::CommentStart { .. } | InlineObject::CommentEnd { .. }));
    let same = |k: usize| (runs[k].1.ins, runs[k].1.del) == key;
    let mut k = i;
    while k > 0 {
        if same(k - 1) {
            k -= 1;
        } else if is_anchor(k - 1) && k > 1 && same(k - 2) {
            k -= 2;
        } else {
            break;
        }
        start = runs[k].0.start;
    }
    let mut k = i;
    while k + 1 < runs.len() {
        if same(k + 1) {
            k += 1;
        } else if is_anchor(k + 1) && k + 2 < runs.len() && same(k + 2) {
            k += 2;
        } else {
            break;
        }
        end = runs[k].0.end;
    }
    Some(start..end)
}

fn resolve_sel(s: &mut Session, accept: bool, next: bool) -> CmdResult {
    // The style change Next / Previous Change selected: that one alone. A caret put at the
    // document start any other way resolves no style change.
    let navigated = navigated_style(s);
    s.review_style = None;
    if let Some(t) = navigated
        && resolve_style_change(s, &t, accept)
    {
        return if next { select_next_unresolved(s) } else { sel_result(s) };
    }
    let (a, b) = s.sel.ordered();
    // Capture this before text revisions are resolved: accepting a deletion or rejecting an
    // insertion can change the body's end position.
    let whole_body = a != b && a == s.doc.start_of(StoryRef::Body) && b == s.doc.end_of(StoryRef::Body);
    // A caret right before a tracked paragraph mark (and no tracked text around it): that mark.
    let mut caret_mark = None;
    // A caret in a paragraph whose own formatting changed (and no tracked text around it).
    let mut caret_props = None;
    let ranged = a != b;
    let (a, b) = if a == b {
        // The change at the caret: the run around it, else the paragraph mark right after it,
        // else the paragraph's formatting, else the table cell's.
        let found = s.doc.para_at(&a).and_then(|p| revision_span(p, a.off));
        let para_fmt = s.doc.para_at(&a).is_some_and(|p| p.props.fmt_change.is_some() || p.props.num_change.is_some());
        let mark_fmt = s.doc.para_at(&a).is_some_and(|p| a.off == p.len() && p.mark.fmt_change.is_some());
        match found {
            Some(r) => (Pos { off: r.start, ..a.clone() }, Pos { off: r.end, ..a }),
            None if mark_fmt || mark_change(s, a.story, &a.path).is_some_and(|m| m.a == a) => {
                caret_mark = Some(a.path.clone());
                (a.clone(), a)
            }
            None if para_fmt => {
                caret_props = Some(a.path.clone());
                (a.clone(), a)
            }
            None => {
                if resolve_cell(s, a.story, &a.path, accept)? {
                    return if next { select_next_unresolved(s) } else { sel_result(s) };
                }
                return nav_change(s, 1);
            }
        }
    } else {
        (a, b)
    };
    // Moves with an end in the range: their other ends go with them.
    let moves = crate::cmd::moves::names_in(s, &a, &b, caret_mark.as_ref());
    for path in s.doc.paths_between(&a, &b).into_iter().rev() {
        let len = s.doc.para(a.story, &path).map(|p| p.len()).unwrap_or(0);
        let from = if path == a.path { a.off } else { 0 };
        let to = if path == b.path { b.off } else { len };
        // A paragraph's mark is in the selection when the selection goes on past it.
        let mark = path != b.path || caret_mark.as_ref() == Some(&path);
        let props = (ranged && (path != b.path || to > from)) || caret_props.as_ref() == Some(&path);
        let _ = resolve_para(s, a.story, &path, (from, to), (mark, props), accept, None)?;
        if ranged {
            resolve_cell(s, a.story, &path, accept)?;
        }
    }
    crate::cmd::moves::resolve(s, &moves, accept)?;
    resolve_styles_sel(s, whole_body, accept)?;
    s.sel = Selection::caret(a);
    s.clamp_selection();
    if next { select_next_unresolved(s) } else { sel_result(s) }
}

fn changes(s: &Session) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    let mk = |path: &wordcraft_doc::Path, off| Pos { story: StoryRef::Body, path: path.clone(), off };
    // Style-definition changes sit at the start of the document, as Word shows them.
    let start = s.doc.start_of(StoryRef::Body);
    for st in &s.doc.styles.styles {
        for (rev, props) in fmt_revisions::style_diffs(st) {
            out.push(Change { style: Some(st.id.clone()), ..Change::format(start.clone(), start.clone(), rev, props) });
        }
    }
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        // A table's, row's and cell's changes sit at the start of the cell's first paragraph.
        if path.last() == 0
            && let Some((tp, r, c)) = path.cell()
            && let Some(t) = s.doc.table(StoryRef::Body, &tp)
        {
            let row = t.rows.get(r);
            let cell = row.and_then(|x| x.cells.get(c));
            let found = [
                (r == 0 && c == 0).then(|| t.props.fmt_change.as_ref().map(|ch| (ch.rev, fmt_revisions::table_diff(&t.props)))).flatten(),
                (c == 0).then(|| row.and_then(|x| x.props.fmt_change.as_ref().map(|ch| (ch.rev, fmt_revisions::row_diff(&x.props))))).flatten(),
                cell.and_then(|x| x.props.fmt_change.as_ref().map(|ch| (ch.rev, fmt_revisions::cell_diff(&x.props)))),
            ];
            for (rev, props) in found.into_iter().flatten() {
                out.push(Change::format(mk(&path, 0), mk(&path, 0), rev, props));
            }
        }
        if let Some(ch) = &p.props.fmt_change {
            out.push(Change::format(mk(&path, 0), mk(&path, p.len()), ch.rev, fmt_revisions::para_diff(&p.props)));
        }
        for (r, c) in p.run_ranges() {
            let kind = run_kind(&s.doc, c.ins, c.del);
            if !kind.is_empty() {
                out.push(Change { a: mk(&path, r.start), b: mk(&path, r.end), kind, rev: c.ins.or(c.del), props: Vec::new(), style: None });
            }
            let Some(ch) = &c.fmt_change else { continue };
            let props = fmt_revisions::char_diff(c);
            // Neighbouring runs changed the same way by the same revision are one change.
            if let Some(last) =
                out.last_mut().filter(|l| l.kind == "format" && l.rev == Some(ch.rev) && l.b == mk(&path, r.start) && l.props == props)
            {
                last.b = mk(&path, r.end);
            } else {
                out.push(Change::format(mk(&path, r.start), mk(&path, r.end), ch.rev, props));
            }
        }
        if let Some(ch) = &p.mark.fmt_change {
            let end = mk(&path, p.len());
            out.push(Change::format(end.clone(), end, ch.rev, fmt_revisions::char_diff(&p.mark)));
        }
        out.extend(mark_change(s, StoryRef::Body, &path));
        if let Some(ch) = p.section.as_ref().and_then(|x| x.fmt_change.as_ref().map(|ch| (ch.rev, x))) {
            let end = mk(&path, p.len());
            out.push(Change::format(end.clone(), end, ch.0, fmt_revisions::section_diff(ch.1)));
        }
    }
    if let Some(ch) = &s.doc.last_section.fmt_change {
        let end = s.doc.end_of(StoryRef::Body);
        out.push(Change::format(end.clone(), end, ch.rev, fmt_revisions::section_diff(&s.doc.last_section)));
    }
    out
}

/// The formatting changes in the body, for balloons: (position, author, properties set).
pub fn format_changes(s: &Session) -> Vec<(Pos, String, Vec<Value>)> {
    changes(s)
        .into_iter()
        .filter(|c| c.kind == "format")
        .map(|c| {
            let author = c.rev.and_then(|r| s.doc.revisions.get(r as usize)).map(|r| r.author.clone()).unwrap_or_default();
            (c.a, author, c.props)
        })
        .collect()
}

/// Whether the document has any tracked formatting change (cheap: stops at the first).
pub fn has_format_changes(doc: &wordcraft_doc::Document) -> bool {
    if doc.last_section.fmt_change.is_some() {
        return true;
    }
    if doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        return true;
    }
    doc.para_paths(StoryRef::Body).iter().any(|path| {
        doc.para(StoryRef::Body, path).is_some_and(|p| {
            p.props.fmt_change.is_some()
                || p.mark.fmt_change.is_some()
                || p.runs.iter().any(|r| r.props.fmt_change.is_some())
                || p.section.as_ref().is_some_and(|x| x.fmt_change.is_some())
                || path.cell().and_then(|(tp, r, c)| doc.table(StoryRef::Body, &tp).map(|t| (t, r, c))).is_some_and(|(t, r, c)| {
                    t.props.fmt_change.is_some()
                        || t.rows.get(r).is_some_and(|x| x.props.fmt_change.is_some() || x.cells.get(c).is_some_and(|x| x.props.fmt_change.is_some()))
                })
        })
    })
}

/// A tracked deletion in the body shown in a balloon (Show revisions in balloons).
#[derive(Clone, Debug, PartialEq)]
pub struct DeletionBalloon {
    /// Where the deleted text was: the balloon's anchor.
    pub at: Pos,
    pub author: String,
    /// The deleted text, a deleted paragraph mark as ¶, shortened to [`DELETION_TEXT_CHARS`].
    pub text: String,
}

/// At most this many characters of deleted text show in a balloon (a deleted page shows its start).
pub const DELETION_TEXT_CHARS: usize = 200;

/// At most this many deletion balloons (a document of many small deletions can't flood the area).
const MAX_DELETION_BALLOONS: usize = 500;

/// The tracked deletions in the body, for balloons, in document order. Deleted text running on
/// across runs, revisions and paragraph marks by the same author is one balloon. The source of a
/// move is left out: it has its "Moved from" balloon ([`move_changes`]).
pub fn deletion_balloons(s: &Session) -> Vec<DeletionBalloon> {
    let doc = &s.doc;
    let author = |rev: u32| doc.revisions.get(rev as usize).map(|r| r.author.clone()).unwrap_or_default();
    let mk = |path: &wordcraft_doc::Path, off| Pos { story: StoryRef::Body, path: path.clone(), off };
    let mut out = Vec::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        for (r, c) in p.run_ranges() {
            // Inserted and then deleted text is a deletion (it's drawn and left out as one).
            let Some(rev) = plain_deletion(doc, c.del) else { continue };
            push_deletion(&mut out, mk(&path, r.start), mk(&path, r.end), author(rev), p.text.get(r).unwrap_or(""));
        }
        if let Some(rev) = plain_deletion(doc, p.mark.del) {
            let at = mk(&path, p.len());
            let next = path.with_last(path.last().saturating_add(1));
            let end = if crate::cmd::has_next_para(s, StoryRef::Body, &path) { mk(&next, 0) } else { at.clone() };
            push_deletion(&mut out, at, end, author(rev), "¶");
        }
    }
    out.into_iter().map(|(d, _, _)| d).collect()
}

/// Add `author`'s deleted `text` (from `at` to `end`) to `out`: to the last balloon when that
/// deletion ends at `at` and is theirs, else as a new one. Each balloon carries where its deletion
/// ends and how many characters its text has.
fn push_deletion(out: &mut Vec<(DeletionBalloon, Pos, usize)>, at: Pos, end: Pos, author: String, text: &str) {
    let joins = out.last().is_some_and(|(d, e, _)| *e == at && d.author == author);
    if !joins {
        if out.len() >= MAX_DELETION_BALLOONS {
            return;
        }
        out.push((DeletionBalloon { at, author, text: String::new() }, end.clone(), 0));
    }
    let Some((d, e, chars)) = out.last_mut() else { return };
    *e = end;
    for c in text.chars() {
        if *chars > DELETION_TEXT_CHARS {
            break;
        }
        let c = match c {
            // Pictures, fields and other objects show no text of their own.
            wordcraft_doc::para::OBJ => continue,
            '\t' | wordcraft_doc::para::LINE_BREAK | wordcraft_doc::para::PAGE_BREAK | wordcraft_doc::para::COLUMN_BREAK => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        *chars += 1;
        d.text.push(if *chars > DELETION_TEXT_CHARS { '…' } else { c });
    }
}

/// A deletion revision that is not the source of a move (`w:moveFrom` is a deletion revision
/// with a move name).
fn plain_deletion(doc: &wordcraft_doc::Document, del: Option<u32>) -> Option<u32> {
    del.filter(|_| doc.move_name(del).is_none())
}

/// Whether the body has any tracked deletion other than a move's source (cheap: stops at the
/// first).
pub fn has_deletions(doc: &wordcraft_doc::Document) -> bool {
    doc.para_paths(StoryRef::Body).iter().any(|path| {
        doc.para(StoryRef::Body, path)
            .is_some_and(|p| plain_deletion(doc, p.mark.del).is_some() || p.runs.iter().any(|r| plain_deletion(doc, r.props.del).is_some()))
    })
}

pub(super) fn nav_change(s: &mut Session, dir: i32) -> CmdResult {
    let list = changes(s);
    let caret = s.sel.ordered();
    // From a navigated style change, the one next to it in the list (they share their anchor).
    let at = navigated_style(s).and_then(|t| list.iter().position(|c| c.style.as_deref() == Some(t.style.as_str()) && c.rev == Some(t.rev)));
    let t = match at {
        Some(i) if dir > 0 && i + 1 < list.len() => list.get(i + 1),
        Some(i) if dir < 0 && i > 0 => list.get(i - 1),
        _ if dir > 0 => list.iter().find(|c| c.a >= caret.1 && (c.a > caret.0 || c.b > caret.1)).or(list.first()),
        _ => list.iter().rev().find(|c| c.b <= caret.0 && (c.b < caret.1 || c.a < caret.0)).or(list.last()),
    };
    if let Some(c) = t {
        select_change(s, c);
    }
    sel_result(s)
}

/// After a change at the caret is resolved: select the first change from the caret on, including
/// one that starts and ends there (an empty paragraph's, a paragraph mark's or a table's
/// formatting), else the first change in the document.
fn select_next_unresolved(s: &mut Session) -> CmdResult {
    let list = changes(s);
    let caret = s.sel.ordered().0;
    if let Some(c) = list.iter().find(|c| c.a >= caret).or(list.first()) {
        select_change(s, c);
    }
    sel_result(s)
}

pub(super) fn list_changes(s: &mut Session, _: &Value) -> CmdResult {
    let list = changes(s);
    Ok(Value::Array(
        list.iter()
            .map(|c| {
                let rev = c.rev.and_then(|r| s.doc.revisions.get(r as usize));
                // The date in UTC when it is known; a file's `w:date` without it is as read.
                let mut v = json!({
                    "kind": c.kind, "start": pos_json(&c.a), "end": pos_json(&c.b),
                    "text": s.doc.copy_range(&c.a, &c.b).plain_text(),
                    "author": rev.map(|r| r.author.clone()), "date": rev.map(|r| r.instant().to_string()),
                });
                if c.kind == "format" {
                    v["description"] = json!(fmt_revisions::describe(&c.props));
                    v["props"] = json!(c.props);
                }
                // One end of a move: its name links it with the other end.
                if let Some(name) = rev.and_then(|r| r.move_name.as_deref()).filter(|_| c.kind.starts_with("move")) {
                    v["move"] = json!(name);
                    v["description"] = json!(if c.kind == "moveFrom" { "Moved from" } else { "Moved to" });
                }
                v
            })
            .collect(),
    ))
}

/// Track Changes Options: change the fields given, return them all. A per-user preference.
pub(super) fn tracking_options(s: &mut Session, v: &Value) -> CmdResult {
    use wordcraft_doc::Rgb;
    use wordcraft_layout::display::{BalloonMode, ChangeBar, CommentDisplay, DeleteMark, InsertMark};
    let mut m = s.prefs.markup.clone();
    let color = |k: &str, auto: &str, cur: Option<Rgb>| -> Result<Option<Rgb>, CmdError> {
        match p::str(v, k) {
            None => Ok(cur),
            Some(c) if c == auto => Ok(None),
            Some(c) => Rgb::parse(c).map(Some).ok_or_else(|| CmdError::Params(format!("`{k}`: \"{auto}\" or RRGGBB"))),
        }
    };
    let pick = |k: &str| p::str(v, k);
    for (k, f) in [
        ("comments", &mut m.comments),
        ("ink", &mut m.ink),
        ("insertionsDeletions", &mut m.insertions_deletions),
        ("formatting", &mut m.formatting),
        ("trackFormatting", &mut m.track_formatting),
    ] {
        if let Some(b) = p::bool(v, k) {
            *f = b;
        }
    }
    if let Some(x) = pick("balloons") {
        m.balloons = BalloonMode::parse(x).ok_or_else(|| CmdError::Params("`balloons`: revisions|inline|commentsAndFormatting".into()))?;
    }
    if let Some(x) = pick("commentDisplay") {
        m.comment_display = CommentDisplay::parse(x).ok_or_else(|| CmdError::Params("`commentDisplay`: margin|selected".into()))?;
    }
    if let Some(x) = pick("insertMark") {
        m.insert_mark = InsertMark::parse(x).ok_or_else(|| CmdError::Params("unknown `insertMark`".into()))?;
    }
    if let Some(x) = pick("deleteMark") {
        m.delete_mark = DeleteMark::parse(x).ok_or_else(|| CmdError::Params("unknown `deleteMark`".into()))?;
    }
    if let Some(x) = pick("moveFromMark") {
        m.move_from_mark = DeleteMark::parse(x).ok_or_else(|| CmdError::Params("unknown `moveFromMark`".into()))?;
    }
    if let Some(x) = pick("moveToMark") {
        m.move_to_mark = InsertMark::parse(x).ok_or_else(|| CmdError::Params("unknown `moveToMark`".into()))?;
    }
    if let Some(x) = pick("changedLines") {
        m.changed_lines = ChangeBar::parse(x).ok_or_else(|| CmdError::Params("unknown `changedLines`".into()))?;
    }
    m.insert_color = color("insertColor", "byAuthor", m.insert_color)?;
    m.delete_color = color("deleteColor", "byAuthor", m.delete_color)?;
    m.changed_lines_color = color("changedLinesColor", "auto", m.changed_lines_color)?;
    m.move_from_color = color("moveFromColor", "byAuthor", m.move_from_color)?;
    m.move_to_color = color("moveToColor", "byAuthor", m.move_to_color)?;
    // Track moves is the document's (`w:doNotTrackMoves`), so changing it is an undo step; the
    // command is pure, so it records the step itself, once every parameter has been accepted.
    // The other options are the user's own, so the command stays available under Restrict
    // Editing; this one edits the document, so it passes the same check as an edit and isn't
    // limited to an exception.
    if let Some(b) = p::bool(v, "trackMoves")
        && b != s.doc.settings.track_moves
    {
        if crate::cmd::protect::check_before(s, "review.trackingOptions", &json!({}))? {
            return Err(CmdError::Disabled(
                "review.trackingOptions: the document is protected; stop protection to change whether moves are tracked".into(),
            ));
        }
        s.checkpoint("Track Changes Options");
        s.doc.settings.track_moves = b;
        s.touch();
    }
    if m != s.prefs.markup {
        s.prefs.markup = m;
        // Hidden deletions leave the layout.
        s.relayout();
    }
    let mut out = tracking_json(&s.prefs.markup);
    out["trackMoves"] = json!(s.doc.settings.track_moves);
    Ok(out)
}

/// The Track Changes Options as `review.trackingOptions` takes them.
pub fn tracking_json(m: &wordcraft_layout::display::MarkupOptions) -> Value {
    let hex = |c: Option<wordcraft_doc::Rgb>, auto: &str| c.map(|c| c.hex()).unwrap_or_else(|| auto.to_string());
    json!({
        "comments": m.comments,
        "ink": m.ink,
        "insertionsDeletions": m.insertions_deletions,
        "formatting": m.formatting,
        "balloons": m.balloons.name(),
        "commentDisplay": m.comment_display.name(),
        "insertMark": m.insert_mark.name(),
        "insertColor": hex(m.insert_color, "byAuthor"),
        "deleteMark": m.delete_mark.name(),
        "deleteColor": hex(m.delete_color, "byAuthor"),
        "changedLines": m.changed_lines.name(),
        "changedLinesColor": hex(m.changed_lines_color, "auto"),
        "trackFormatting": m.track_formatting,
        "moveFromMark": m.move_from_mark.name(),
        "moveFromColor": hex(m.move_from_color, "byAuthor"),
        "moveToMark": m.move_to_mark.name(),
        "moveToColor": hex(m.move_to_color, "byAuthor"),
    })
}
