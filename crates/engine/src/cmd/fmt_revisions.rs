//! Tracked formatting changes (#41): recording them while Track Changes is on, describing them
//! ("Formatted: Bold, Size: 14 pt") and accepting or rejecting them.
//!
//! Recording isn't done by each formatting command: after any command that edits the document,
//! [`record`] compares the paragraphs it changed with the document before it. Where a paragraph
//! kept its text but its runs, mark or properties were formatted differently, the change is kept
//! as a formatting revision holding the formatting before it (`w:rPrChange` / `w:pPrChange`).
//! Like Word, an author's later changes to the same text keep the formatting before their first
//! one, and formatting changed back to what it was stops being a change.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use wordcraft_doc::numbering::Numbering;
use wordcraft_doc::props::VMerge;
use wordcraft_doc::props::{CellProps, CharProps, NumRef, ParaProps, PropChange, RowProps, TableProps};
use wordcraft_doc::section::SectionProps;
use wordcraft_doc::styles::{Style, StyleSheet};
use wordcraft_doc::table::{Cell, Row, Table};
use wordcraft_doc::{Block, Blocks, ControlWrap, Document, InlineObject, Paragraph, Path, Revision, RevisionKind, StoryRef};

use crate::Session;

/// Commands whose formatting edits aren't the author's own changes: accepting or rejecting
/// changes, comparing documents, undo and redo, and opening or replacing the document.
fn records(id: &str) -> bool {
    !(id.starts_with("review.accept")
        || id.starts_with("review.reject")
        || matches!(id, "review.compare" | "review.combine" | "edit.undo" | "edit.redo")
        || id.starts_with("file."))
}

/// Deepest table nesting depth (`0`-indexed) whose table, row, and cell formatting changes are
/// recorded and resolved. Aligned with `depth < wordcraft_doc::table::MAX_TABLE_DEPTH` (`0..=17`,
/// 18 nested tables) in Compare's cell-by-cell media recorder (`cmd::tools::compare`) so every
/// container formatting record that Compare can emit is reachable by [`resolve_containers`].
pub(crate) const MAX_DEPTH: usize = wordcraft_doc::table::MAX_TABLE_DEPTH - 1;

/// A paragraph's, table's or cell's tracked formatting change, if it carries one.
type Slot<T> = Option<Box<PropChange<T>>>;

/// What a [`Slot`] should become (which may be no change at all).
struct Replacement<T>(Slot<T>);

struct Recorder<'a> {
    author: String,
    date: String,
    before: &'a [Revision],
    revisions: &'a mut Vec<Revision>,
    rid: Option<u32>,
    /// Compare Documents adopts the revised paragraph (and so its embedded section) wholesale, so
    /// the revised section's headers and footers would otherwise survive adoption untracked while
    /// [`resolve_section`] preserves the current references across accept/reject — Reject could
    /// never restore the original's. The compare entry points set this so [`Recorder::para`] keeps
    /// the ORIGINAL references; the editing path leaves it false, unchanged.
    keep_section_refs: bool,
    /// Compare Documents adopts tables from another document whose revision list does not match
    /// the result's. When set (in [`compare_block`] / [`compare_block_in`]), table, row, and cell
    /// comparisons never preserve or copy pre-existing `fmt_change` records from either input: a
    /// record exists in the result only when Compare itself creates one for a stripped-property
    /// difference.
    clear_table_prior: bool,
    /// Set by Compare entry points: run formatting is never suppressed as the author's own live
    /// insertion (`own_insert`), and matched paragraphs preserve valid original-side `fmt_change`
    /// records (`rev < orig_rev_len`) when live formatting matches while clearing foreign remainders.
    compare_mode: bool,
    /// Length of the original document's revision table before Compare appended its own revisions.
    /// Original-side `fmt_change` records with `rev < orig_rev_len` remain valid in the result.
    orig_rev_len: usize,
    /// Whether this recorder created a new Compare formatting change (`fb != fa`).
    recorded: bool,
}

impl Recorder<'_> {
    /// The author's formatting revision for this command (made on first use).
    fn rid(&mut self) -> u32 {
        if let Some(r) = self.rid {
            return r;
        }
        let found = self.revisions.iter().rposition(|r| r.kind == RevisionKind::Format && r.author == self.author && r.instant() == self.date);
        let r = match found {
            Some(i) => i as u32,
            None => {
                self.revisions.push(crate::cmd::made_revision(RevisionKind::Format, self.author.clone(), self.date.clone()));
                self.revisions.len().saturating_sub(1) as u32
            }
        };
        self.rid = Some(r);
        r
    }

    fn own(&self, rev: u32) -> bool {
        self.before.get(rev as usize).is_some_and(|r| r.author == self.author)
    }

    /// The tracked change `after` should carry, given the props `before` the command (`f` strips
    /// everything that isn't formatting); `None` when it already carries the right one.
    ///
    /// In Compare mode (`compare_mode`), `after`'s foreign records have already been cleared: when
    /// live formatting matches (`fb == fa`), any valid original-side pending formatting record
    /// (`rev < orig_rev_len`) is preserved so Reject All matches rejecting the original directly;
    /// when live formatting differs (`fb != fa`), Compare records its own change with `fb` as `old`.
    fn change<T: Clone + PartialEq>(&mut self, before: &T, after: &T, f: fn(&T) -> T, get: fn(&T) -> &Slot<T>) -> Option<Replacement<T>> {
        let (fb, fa) = (f(before), f(after));
        let (had, has) = (get(before), get(after));
        if self.compare_mode {
            let want = if fb == fa {
                had.as_ref().filter(|c| (c.rev as usize) < self.orig_rev_len).cloned()
            } else {
                self.recorded = true;
                PropChange::boxed(self.rid(), fb)
            };
            return (want != *has).then_some(Replacement(want));
        }
        self.change_values(fb, fa, had, has)
    }

    /// As [`Self::change`], for table/row/cell properties. When `clear_table_prior` is set,
    /// pre-existing table-family records from either input are never kept or resurrected: a
    /// `fmt_change` is written if and only if the stripped properties differ, using Compare's own
    /// revision id and the stripped original properties as `old`.
    fn table_change<T: Clone + PartialEq>(&mut self, before: &T, after: &T, f: fn(&T) -> T, get: fn(&T) -> &Slot<T>) -> Option<Replacement<T>> {
        if !self.clear_table_prior {
            return self.change(before, after, f, get);
        }
        let (fb, fa) = (f(before), f(after));
        let has = get(after);
        let want = if fb == fa {
            None
        } else {
            self.recorded = true;
            PropChange::boxed(self.rid(), fb)
        };
        (want != *has).then_some(Replacement(want))
    }

    fn change_values<T: Clone + PartialEq>(&mut self, fb: T, fa: T, had: &Slot<T>, has: &Slot<T>) -> Option<Replacement<T>> {
        let want = if fb == fa {
            // Not formatted by this command: keep the change it carries (or carried).
            if has.is_some() {
                return None;
            }
            had.clone()
        } else {
            // The author's own earlier change keeps the formatting before it; another author's
            // is superseded by this one.
            let own = had.as_ref().filter(|c| self.own(c.rev));
            let old = own.map(|c| c.old.clone()).unwrap_or(fb);
            if old == fa {
                None
            } else {
                let rev = own.map(|c| c.rev).unwrap_or_else(|| self.rid());
                PropChange::boxed(rev, old)
            }
        };
        (want != *has).then_some(Replacement(want))
    }

    /// Record the formatting changes between `b` and `a` (the same text) into `a`.
    fn para(&mut self, b: &Paragraph, a: &mut Paragraph) {
        let mut runs = Vec::new();
        let (rb, ra): (Vec<_>, Vec<_>) = (b.run_ranges().collect(), a.run_ranges().collect());
        let (mut i, mut j) = (0, 0);
        while let (Some((x, pb)), Some((y, pa))) = (rb.get(i), ra.get(j)) {
            let (from, to) = (x.start.max(y.start), x.end.min(y.end));
            // Formatting text the author is inserting themselves changes the insertion, as in Word.
            let own_insert = !self.compare_mode && pa.ins.and_then(|i| self.revisions.get(i as usize)).is_some_and(|r| r.author == self.author);
            if from < to
                && !own_insert
                && let Some(want) = self.change(*pb, *pa, CharProps::formatting, |c| &c.fmt_change)
            {
                runs.push((from, to, want.0));
            }
            if x.end <= y.end {
                i += 1;
            }
            if y.end <= x.end {
                j += 1;
            }
        }
        let mark = self.change(&b.mark, &a.mark, CharProps::formatting, |c| &c.fmt_change);
        let props = self.change(&b.props, &a.props, ParaProps::formatting, |p| &p.fmt_change);
        // The section's properties on the paragraph (`w:sectPrChange`).
        let section = match (b.section.as_deref(), a.section.as_deref()) {
            (Some(bs), Some(x)) => self.change(bs, x, strip_section, |s| &s.fmt_change),
            _ => None,
        };
        // Compare Documents adopts the revised paragraph whole: an embedded section's revised
        // headers and footers are content (not formatting — `strip_section` leaves them out), and
        // `resolve_section` preserves the current references, so left alone they would leak the
        // revised document's stories in and Reject could never restore the original's. Keep the
        // ORIGINAL references when both paragraphs carry a section. If only one side does, the
        // difference is left exactly as before (no `w:sectPrChange`, and the single section's
        // references stand).
        if self.keep_section_refs
            && let (Some(bs), Some(x)) = (b.section.as_deref(), a.section.as_deref_mut())
        {
            x.headers = bs.headers;
            x.footers = bs.footers;
        }
        if runs.is_empty() && mark.is_none() && props.is_none() && section.is_none() {
            return;
        }
        for (from, to, want) in runs {
            let _ = a.format(from, to, &|c| c.fmt_change = want.clone());
        }
        if let Some(Replacement(m)) = mark {
            a.mark.fmt_change = m;
        }
        if let Some(Replacement(p)) = props {
            a.props.fmt_change = p;
        }
        if let Some(Replacement(w)) = section
            && let Some(s) = a.section.as_deref_mut()
        {
            s.fmt_change = w;
        }
        a.normalize();
        a.touch();
    }

    fn blocks(&mut self, before: &Blocks, after: &mut Blocks, depth: usize) {
        if before.len() != after.len() || depth > MAX_DEPTH {
            return;
        }
        for (b, a) in before.iter().zip(after.iter_mut()) {
            if Arc::ptr_eq(b, a) {
                continue;
            }
            self.block(b, a, depth);
        }
    }

    /// Record the formatting changes between one original and one revised block: a paragraph with
    /// the same text, or a table whose row count and grid match. The table's gate is per row, not
    /// all-or-nothing: every row's own properties are compared, and only a row whose cell count
    /// differs has its cells skipped, while the other rows' cells are still compared.
    fn block(&mut self, before: &Arc<Block>, after: &mut Arc<Block>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match (&**before, &**after) {
            (Block::Para(pb), Block::Para(pa)) if depth <= wordcraft_doc::PARA_WALK_DEPTH && pb.text == pa.text => {
                if let Block::Para(pa) = Arc::make_mut(after) {
                    self.para(pb, pa);
                }
            }
            (Block::Table(tb), Block::Table(ta)) if tb.rows.len() == ta.rows.len() && tb.grid == ta.grid => {
                let Block::Table(ta) = Arc::make_mut(after) else { return };
                if let Some(Replacement(w)) = self.table_change(&tb.props, &ta.props, strip_table, |t| &t.fmt_change) {
                    ta.props.fmt_change = w;
                }
                let row_strip = if self.clear_table_prior { strip_row_compare } else { strip_row };
                for (rb, ra) in tb.rows.iter().zip(ta.rows.iter_mut()) {
                    if let Some(Replacement(w)) = self.table_change(&rb.props, &ra.props, row_strip, |r| &r.fmt_change) {
                        ra.props.fmt_change = w;
                    }
                    if rb.cells.len() != ra.cells.len() {
                        continue;
                    }
                    for (cb, ca) in rb.cells.iter().zip(ra.cells.iter_mut()) {
                        // Merges are structure, not formatting: span and vertical merge stay out.
                        if let Some(Replacement(w)) = self.table_change(&cb.props, &ca.props, strip_cell, |c| &c.fmt_change) {
                            ca.props.fmt_change = w;
                        }
                        self.blocks(&cb.blocks, &mut ca.blocks, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// Record the style-definition changes between `before` and `after` (the same style list):
    /// a style `after` formats differently from `before` carries the style as it was.
    fn styles(&mut self, before: &[Style], after: &mut [Style]) {
        for (b, a) in before.iter().zip(after.iter_mut()) {
            if b.id != a.id || b == &*a {
                continue;
            }
            // A later property edit by the same author remains one style change, even when the
            // first command changed only run properties and the next only paragraph properties.
            let command_rid = self.rid;
            let prior_style_rid =
                [b.para_change.as_ref().map(|ch| ch.rev), b.chr_change.as_ref().map(|ch| ch.rev)].into_iter().flatten().find(|rev| self.own(*rev));
            if let Some(rev) = prior_style_rid {
                self.rid = Some(rev);
            }
            if let Some(Replacement(want)) = self.change_values(b.para.formatting(), a.para.formatting(), &b.para_change, &a.para_change) {
                a.para_change = want;
            }
            if let Some(Replacement(want)) = self.change_values(b.chr.formatting(), a.chr.formatting(), &b.chr_change, &a.chr_change) {
                a.chr_change = want;
            }
            if prior_style_rid.is_some() {
                self.rid = command_rid;
            }
        }
    }
}

/// The formatting-comparison strips: what isn't formatting in these properties. A row's grid
/// offsets and a cell's merge are structure, and a section's headers and footers are content.
fn strip_table(t: &TableProps) -> TableProps {
    TableProps { fmt_change: None, ..t.clone() }
}
fn strip_row(r: &RowProps) -> RowProps {
    RowProps { fmt_change: None, grid_before: 0, w_before: None, grid_after: 0, w_after: None, ..r.clone() }
}
fn strip_row_compare(r: &RowProps) -> RowProps {
    RowProps {
        fmt_change: None,
        exceptions: r.exceptions.as_deref().map(|e| Box::new(strip_table(e))),
        grid_before: 0,
        w_before: None,
        grid_after: 0,
        w_after: None,
        ..r.clone()
    }
}
fn strip_cell(c: &CellProps) -> CellProps {
    CellProps { fmt_change: None, merge_change: None, span: 0, vmerge: VMerge::None, ..c.clone() }
}
fn strip_section(s: &SectionProps) -> SectionProps {
    SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() }
}

/// Keep the formatting changes the command `id` made to `s.doc` (compared with `before`) as
/// tracked formatting changes, when Track Changes and Track Formatting are on.
pub(crate) fn record(s: &mut Session, id: &str, before: &Document) {
    if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting || !records(id) {
        return;
    }
    let author = s.author.clone();
    let doc = &mut s.doc;
    let mut r = Recorder {
        author,
        date: super::now_iso(),
        before: &before.revisions,
        revisions: &mut doc.revisions,
        rid: None,
        keep_section_refs: false,
        clear_table_prior: false,
        compare_mode: false,
        orig_rev_len: 0,
        recorded: false,
    };
    r.blocks(&before.body, &mut doc.body, 0);
    for (k, pb) in &before.parts {
        if let Some(pa) = doc.parts.get_mut(k) {
            r.blocks(&pb.blocks, &mut pa.blocks, 0);
        }
    }
    r.styles(&before.styles.styles, &mut std::sync::Arc::make_mut(&mut doc.styles).styles);
}

/// Builds the tracked paragraph-property change for a command that also changes the paragraph's
/// text. The ordinary after-command recorder deliberately compares only paragraphs with identical
/// text, so mixed text/paragraph-format transformations use this before assigning their props.
/// Made once per command, before it creates revisions: it keeps the revisions as they were then
/// (all `Recorder::own` needs), instead of copying the list for every paragraph.
pub(crate) struct ParaPropTracker {
    before: Vec<Revision>,
}

impl ParaPropTracker {
    pub(crate) fn new(s: &Session) -> Self {
        let tracking = s.doc.settings.track_changes && s.prefs.markup.track_formatting;
        ParaPropTracker { before: if tracking { s.doc.revisions.clone() } else { Vec::new() } }
    }

    pub(crate) fn changed(&self, s: &mut Session, before: &ParaProps, after: &ParaProps) -> Option<Box<PropChange<ParaProps>>> {
        if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting {
            return after.fmt_change.clone();
        }
        let mut r = Recorder {
            author: s.author.clone(),
            date: super::now_iso(),
            before: &self.before,
            revisions: &mut s.doc.revisions,
            rid: None,
            keep_section_refs: false,
            clear_table_prior: false,
            compare_mode: false,
            orig_rev_len: 0,
            recorded: false,
        };
        r.change(before, after, ParaProps::formatting, |p| &p.fmt_change)
            .map(|Replacement(change)| change)
            .unwrap_or_else(|| after.fmt_change.clone())
    }
}

/// Record the paragraph formatting a command changed on the paragraph at `path` whose text it also
/// changed, which [`record`] doesn't compare: `before` is the paragraph's properties before the
/// command. As in [`record`], the author's own earlier change keeps the formatting before it and
/// another author's is superseded.
pub(crate) fn record_para_props(s: &mut Session, story: StoryRef, path: &Path, before: &ParaProps) -> Result<(), crate::CmdError> {
    if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting {
        return Ok(());
    }
    let Some(after) = s.doc.para(story, path).map(|p| p.props.clone()) else { return Ok(()) };
    let revisions = s.doc.revisions.clone();
    let mut r = Recorder {
        author: s.author.clone(),
        date: super::now_iso(),
        before: &revisions,
        revisions: &mut s.doc.revisions,
        rid: None,
        keep_section_refs: false,
        clear_table_prior: false,
        compare_mode: false,
        orig_rev_len: 0,
        recorded: false,
    };
    if let Some(Replacement(want)) = r.change(before, &after, ParaProps::formatting, |p| &p.fmt_change) {
        let p = s.doc.para_mut(story, path)?;
        p.props.fmt_change = want;
        p.touch();
    }
    Ok(())
}

/// Whether a `CharProps` carries any tracked revision metadata (`ins`, `del`, or `fmt_change`).
fn char_has_revisions(c: &CharProps) -> bool {
    c.ins.is_some() || c.del.is_some() || c.fmt_change.is_some()
}

/// Clears tracked revision metadata (`ins`, `del`, `fmt_change`) from `c`, returning whether any
/// was present.
fn clear_char_revisions(c: &mut CharProps) -> bool {
    let changed = char_has_revisions(c);
    if changed {
        c.ins = None;
        c.del = None;
        c.fmt_change = None;
    }
    changed
}

fn leaf_object_has_revisions(obj: &InlineObject) -> bool {
    match obj {
        InlineObject::Ruby { props, .. } => char_has_revisions(props),
        InlineObject::ControlStart { control } => control.run_props.as_ref().is_some_and(char_has_revisions),
        _ => false,
    }
}

fn object_has_revisions(obj: &InlineObject) -> bool {
    let InlineObject::Group { children, .. } = obj else {
        return leaf_object_has_revisions(obj);
    };
    let mut stack = vec![children.as_slice()];
    while let Some(cur) = stack.pop() {
        for ch in cur {
            match &ch.obj {
                InlineObject::Group { children: inner, .. } => {
                    if !inner.is_empty() {
                        stack.push(inner.as_slice());
                    }
                }
                other => {
                    if leaf_object_has_revisions(other) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn clear_leaf_object_revisions(obj: &mut InlineObject) -> bool {
    match obj {
        InlineObject::Ruby { props, .. } => clear_char_revisions(props),
        InlineObject::ControlStart { control } => control.run_props.as_mut().is_some_and(clear_char_revisions),
        _ => false,
    }
}

/// Clears foreign revision metadata from inline objects (`Ruby::props` and
/// `ControlStart::control.run_props`), walking nested `Group` children iteratively.
pub(crate) fn clear_object_revisions(obj: &mut InlineObject) -> bool {
    let InlineObject::Group { children, .. } = obj else {
        return clear_leaf_object_revisions(obj);
    };
    let mut changed = false;
    let mut stack = vec![children.as_mut_slice()];
    while let Some(cur) = stack.pop() {
        for ch in cur {
            match &mut ch.obj {
                InlineObject::Group { children: inner, .. } => {
                    if !inner.is_empty() {
                        stack.push(inner.as_mut_slice());
                    }
                }
                other => changed |= clear_leaf_object_revisions(other),
            }
        }
    }
    changed
}

fn controls_have_revisions(wrap: &ControlWrap) -> bool {
    wrap.open.iter().any(|c| c.run_props.as_ref().is_some_and(char_has_revisions))
}

/// Clears foreign revision metadata from content-control `run_props` wrapped around a table, row,
/// or cell.
pub(crate) fn clear_controls_revisions(wrap: &mut ControlWrap) -> bool {
    let mut changed = false;
    for c in &mut wrap.open {
        if let Some(rp) = &mut c.run_props {
            changed |= clear_char_revisions(rp);
        }
    }
    changed
}

/// Clears foreign revision metadata from list-level character formatting (`AbstractNum::levels` and
/// `Num::level_overrides`) in a revised document's numbering table before list adoption.
pub(crate) fn clear_numbering_revisions(numbering: &mut Arc<Numbering>) {
    let needs = numbering.abstracts.iter().any(|a| a.levels.iter().any(|l| char_has_revisions(&l.chr)))
        || numbering.nums.iter().any(|n| n.level_overrides.iter().any(|(_, l)| char_has_revisions(&l.chr)));
    if !needs {
        return;
    }
    let numbering = Arc::make_mut(numbering);
    for abs in &mut numbering.abstracts {
        for lvl in &mut abs.levels {
            clear_char_revisions(&mut lvl.chr);
        }
    }
    for num in &mut numbering.nums {
        for (_, lvl) in &mut num.level_overrides {
            clear_char_revisions(&mut lvl.chr);
        }
    }
}

/// Whether `p` carries any tracked formatting/numbering revision metadata (`fmt_change` or
/// `num_change`, plus foreign inline object revisions, excluding text `ins`/`del`).
fn para_has_fmt_revisions(p: &Paragraph) -> bool {
    p.runs.iter().any(|r| r.props.fmt_change.is_some())
        || p.mark.fmt_change.is_some()
        || p.props.fmt_change.is_some()
        || p.props.num_change.is_some()
        || p.section.as_deref().is_some_and(|s| s.fmt_change.is_some())
        || p.objects.iter().any(object_has_revisions)
}

/// Clears tracked formatting/numbering revision metadata (and foreign inline object revisions)
/// from `p` without touching text `ins`/`del`.
fn clear_para_fmt_revisions(p: &mut Paragraph) {
    if !para_has_fmt_revisions(p) {
        return;
    }
    for r in &mut p.runs {
        r.props.fmt_change = None;
    }
    p.mark.fmt_change = None;
    p.props.fmt_change = None;
    p.props.num_change = None;
    if let Some(sect) = p.section.as_deref_mut() {
        sect.fmt_change = None;
    }
    for obj in &mut p.objects {
        clear_object_revisions(obj);
    }
    p.normalize();
    p.touch();
}

/// Whether `p` carries any tracked revision metadata (run or paragraph-mark `ins`/`del`/`fmt_change`,
/// paragraph `fmt_change`/`num_change`, embedded section `fmt_change`, or inline object revisions).
fn para_has_revisions(p: &Paragraph) -> bool {
    p.runs.iter().any(|r| r.props.ins.is_some() || r.props.del.is_some() || r.props.fmt_change.is_some())
        || p.mark.ins.is_some()
        || p.mark.del.is_some()
        || p.mark.fmt_change.is_some()
        || p.props.fmt_change.is_some()
        || p.props.num_change.is_some()
        || p.section.as_deref().is_some_and(|s| s.fmt_change.is_some())
        || p.objects.iter().any(object_has_revisions)
}

/// Cleans foreign tracked revision metadata from a revised paragraph `p`. Foreign `ins`,
/// `fmt_change`, `num_change`, embedded-section `fmt_change`, and inline object (`Ruby` /
/// `ControlStart`) revisions are cleared. When `rebind_del` is `Some(del_rev)`, any pending run or
/// paragraph-mark deletion is rebound to `del_rev` so Accept All still deletes it (never silently
/// promoting deleted text to live content); when `None`, deletions are stripped too. Returns
/// whether any deletion was rebound.
pub(crate) fn clean_revised_para_revisions(p: &mut Paragraph, rebind_del: Option<u32>) -> bool {
    if !para_has_revisions(p) {
        return false;
    }
    let mut rebound_del = false;
    for r in &mut p.runs {
        r.props.ins = None;
        if r.props.del.is_some() {
            r.props.del = rebind_del;
            rebound_del |= rebind_del.is_some();
        }
        r.props.fmt_change = None;
    }
    p.mark.ins = None;
    if p.mark.del.is_some() {
        p.mark.del = rebind_del;
        rebound_del |= rebind_del.is_some();
    }
    p.mark.fmt_change = None;
    p.props.fmt_change = None;
    p.props.num_change = None;
    if let Some(sect) = p.section.as_deref_mut() {
        sect.fmt_change = None;
    }
    for obj in &mut p.objects {
        clear_object_revisions(obj);
    }
    p.normalize();
    p.touch();
    rebound_del
}

/// Cleans foreign tracked revision metadata from a matched revised paragraph `p` against its
/// original counterpart `orig` (whose valid revision indices are `< orig_rev_len`), preserving
/// endpoint equivalence with direct Accept All (revised) and direct Reject All (original):
/// - Foreign `ins`/`fmt_change`/`num_change`/section `fmt_change` on `p` are cleared.
/// - Pending `del` on `p` (runs or mark) stays deletable on Accept All: if `orig` already carried
///   a valid `del` on the same range/mark, that original revision is kept; otherwise it is rebound
///   to `compare_del` and counted as a new Compare change.
/// - Valid pending `ins` on `orig` (runs when `orig.text == p.text`, and mark) is preserved so
///   Reject All still removes it.
/// Returns whether Compare had to attribute at least one newly rebound deletion to `compare_del`.
pub(crate) fn clean_matched_para_revisions(orig: &Paragraph, p: &mut Paragraph, orig_rev_len: usize, compare_del: u32) -> bool {
    let valid_orig = |rev: Option<u32>| rev.filter(|&r| (r as usize) < orig_rev_len);
    let same_text = orig.text == p.text;
    let orig_has_ins = valid_orig(orig.mark.ins).is_some() || (same_text && orig.runs.iter().any(|r| valid_orig(r.props.ins).is_some()));
    if !para_has_revisions(p) && !orig_has_ins {
        return false;
    }

    let rev_run_dels: Vec<std::ops::Range<usize>> = if p.runs.iter().any(|r| r.props.del.is_some()) {
        p.run_ranges().filter_map(|(range, c)| c.del.is_some().then_some(range)).collect()
    } else {
        Vec::new()
    };
    let rev_mark_del = p.mark.del.is_some();

    clean_revised_para_revisions(p, None);

    let mut new_del_change = false;
    let mut restored_any = false;
    if !rev_run_dels.is_empty() {
        if same_text {
            let orig_runs: Vec<_> = orig.run_ranges().collect();
            let (mut i, mut j) = (0usize, 0usize);
            while let (Some(dr), Some((or, oc))) = (rev_run_dels.get(i), orig_runs.get(j)) {
                let (from, to) = (dr.start.max(or.start), dr.end.min(or.end));
                if from < to {
                    let rev = match valid_orig(oc.del) {
                        Some(r) => r,
                        None => {
                            new_del_change = true;
                            compare_del
                        }
                    };
                    let _ = p.format(from, to, &|c| c.del = Some(rev));
                    restored_any = true;
                }
                if dr.end <= or.end {
                    i += 1;
                }
                if or.end <= dr.end {
                    j += 1;
                }
            }
        } else {
            for dr in rev_run_dels {
                let _ = p.format(dr.start, dr.end, &|c| c.del = Some(compare_del));
                new_del_change = true;
                restored_any = true;
            }
        }
    }
    if same_text && orig.runs.iter().any(|r| valid_orig(r.props.ins).is_some()) {
        for (range, oc) in orig.run_ranges() {
            if let Some(orig_ins) = valid_orig(oc.ins) {
                let _ = p.format(range.start, range.end, &|c| c.ins = Some(orig_ins));
                restored_any = true;
            }
        }
    }
    if rev_mark_del {
        p.mark.del = Some(match valid_orig(orig.mark.del) {
            Some(r) => r,
            None => {
                new_del_change = true;
                compare_del
            }
        });
        restored_any = true;
    }
    if let Some(orig_ins) = valid_orig(orig.mark.ins) {
        p.mark.ins = Some(orig_ins);
        restored_any = true;
    }
    if restored_any {
        p.normalize();
        p.touch();
    }
    new_del_change
}

/// Clears foreign paragraph-property revision snapshots (`p.props.fmt_change` and
/// `p.props.num_change`), inline object (`Ruby` / `ControlStart`) revisions, and table/row/cell
/// content-control `run_props` revisions across `b` (including inside nested tables at any depth)
/// without altering live properties, text `ins`/`del`, or table-family `fmt_change` records.
/// Called before list adoption and diffing so discarded foreign metadata cannot skew list
/// adoption, object equality, or table-cell matching.
pub(crate) fn clear_para_prop_revisions(b: &mut Arc<Block>) {
    fn has_any(b: &Block) -> bool {
        let mut stack = vec![b];
        while let Some(cur) = stack.pop() {
            match cur {
                Block::Para(p) => {
                    if p.props.fmt_change.is_some() || p.props.num_change.is_some() || p.objects.iter().any(object_has_revisions) {
                        return true;
                    }
                }
                Block::Table(t) => {
                    if controls_have_revisions(&t.controls) {
                        return true;
                    }
                    for row in &t.rows {
                        if controls_have_revisions(&row.controls) {
                            return true;
                        }
                        for cell in &row.cells {
                            if controls_have_revisions(&cell.controls) {
                                return true;
                            }
                            for cb in &cell.blocks {
                                stack.push(cb);
                            }
                        }
                    }
                }
            }
        }
        false
    }
    if !has_any(b) {
        return;
    }
    let mut stack = vec![Arc::make_mut(b)];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => {
                let mut changed = p.props.fmt_change.take().is_some() | p.props.num_change.take().is_some();
                for obj in &mut p.objects {
                    changed |= clear_object_revisions(obj);
                }
                if changed {
                    p.touch();
                }
            }
            Block::Table(t) => {
                clear_controls_revisions(&mut t.controls);
                for row in &mut t.rows {
                    clear_controls_revisions(&mut row.controls);
                    for cell in &mut row.cells {
                        clear_controls_revisions(&mut cell.controls);
                        for cb in &mut cell.blocks {
                            if has_any(cb) {
                                stack.push(Arc::make_mut(cb));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Whether `b` (a paragraph, table, or any nested block inside table cells at any depth) carries
/// any tracked revision record.
fn block_has_revisions(b: &Block) -> bool {
    let mut stack = vec![b];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => {
                if para_has_revisions(p) {
                    return true;
                }
            }
            Block::Table(t) => {
                if t.props.fmt_change.is_some() || controls_have_revisions(&t.controls) {
                    return true;
                }
                for row in &t.rows {
                    if row.props.fmt_change.is_some()
                        || row.props.exceptions.as_deref().is_some_and(|e| e.fmt_change.is_some())
                        || controls_have_revisions(&row.controls)
                    {
                        return true;
                    }
                    for cell in &row.cells {
                        if cell.props.fmt_change.is_some() || cell.props.merge_change.is_some() || controls_have_revisions(&cell.controls) {
                            return true;
                        }
                        for cb in &cell.blocks {
                            stack.push(cb);
                        }
                    }
                }
            }
        }
    }
    false
}

/// Whether `b` carries any tracked formatting/merge revision metadata (excluding paragraph text
/// `ins`/`del`).
fn block_has_fmt_revisions(b: &Block) -> bool {
    let mut stack = vec![b];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => {
                if para_has_fmt_revisions(p) {
                    return true;
                }
            }
            Block::Table(t) => {
                if t.props.fmt_change.is_some() || controls_have_revisions(&t.controls) {
                    return true;
                }
                for row in &t.rows {
                    if row.props.fmt_change.is_some()
                        || row.props.exceptions.as_deref().is_some_and(|e| e.fmt_change.is_some())
                        || controls_have_revisions(&row.controls)
                    {
                        return true;
                    }
                    for cell in &row.cells {
                        if cell.props.fmt_change.is_some() || cell.props.merge_change.is_some() || controls_have_revisions(&cell.controls) {
                            return true;
                        }
                        for cb in &cell.blocks {
                            stack.push(cb);
                        }
                    }
                }
            }
        }
    }
    false
}

/// Clears tracked formatting/merge revision metadata in `b` at any depth without touching paragraph
/// text `ins`/`del`.
fn clear_block_fmt_revisions(b: &mut Arc<Block>) {
    if !block_has_fmt_revisions(b) {
        return;
    }
    let mut stack = vec![Arc::make_mut(b)];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => clear_para_fmt_revisions(p),
            Block::Table(t) => {
                t.props.fmt_change = None;
                clear_controls_revisions(&mut t.controls);
                for row in &mut t.rows {
                    row.props.fmt_change = None;
                    if let Some(ex) = row.props.exceptions.as_deref_mut() {
                        ex.fmt_change = None;
                    }
                    clear_controls_revisions(&mut row.controls);
                    for cell in &mut row.cells {
                        cell.props.fmt_change = None;
                        cell.props.merge_change = None;
                        clear_controls_revisions(&mut cell.controls);
                        for cb in &mut cell.blocks {
                            if block_has_fmt_revisions(cb) {
                                stack.push(Arc::make_mut(cb));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Cleans every foreign tracked revision record in `b` (paragraphs, runs, marks, embedded sections,
/// inline objects, tables, rows including per-row `exceptions`, cells, content controls, and
/// nested blocks at any depth). When `rebind_del` is `Some(del_rev)`, pending paragraph run/mark
/// deletions are rebound to `del_rev` instead of being silently promoted to live content. Returns
/// whether any deletion was rebound.
pub(crate) fn clean_revised_block_revisions(b: &mut Arc<Block>, rebind_del: Option<u32>) -> bool {
    if !block_has_revisions(b) {
        return false;
    }
    let mut rebound_del = false;
    let mut stack = vec![Arc::make_mut(b)];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => rebound_del |= clean_revised_para_revisions(p, rebind_del),
            Block::Table(t) => {
                t.props.fmt_change = None;
                clear_controls_revisions(&mut t.controls);
                for row in &mut t.rows {
                    row.props.fmt_change = None;
                    if let Some(ex) = row.props.exceptions.as_deref_mut() {
                        ex.fmt_change = None;
                    }
                    clear_controls_revisions(&mut row.controls);
                    for cell in &mut row.cells {
                        cell.props.fmt_change = None;
                        cell.props.merge_change = None;
                        clear_controls_revisions(&mut cell.controls);
                        for cb in &mut cell.blocks {
                            if block_has_revisions(cb) {
                                stack.push(Arc::make_mut(cb));
                            }
                        }
                    }
                }
            }
        }
    }
    rebound_del
}

/// Cleans foreign tracked revisions in a matched revised block `new` against its original
/// counterpart `orig`, preserving valid original `ins`/`del` on matching paragraphs and rebinding
/// revised-only deletions to `compare_del` at any nesting depth. Returns whether Compare had to
/// attribute at least one newly rebound deletion to `compare_del`.
pub(crate) fn clean_matched_block_revisions(orig: &Block, new: &mut Arc<Block>, orig_rev_len: usize, compare_del: u32) -> bool {
    let mut new_del_change = false;
    let mut stack: Vec<(Option<&Block>, &mut Arc<Block>)> = vec![(Some(orig), new)];
    while let Some((o_opt, n_arc)) = stack.pop() {
        match (o_opt, &**n_arc) {
            (Some(Block::Para(op)), Block::Para(_)) => {
                let valid_orig_ins = op.mark.ins.is_some_and(|r| (r as usize) < orig_rev_len)
                    || op.runs.iter().any(|r| r.props.ins.is_some_and(|i| (i as usize) < orig_rev_len));
                if block_has_revisions(n_arc) || valid_orig_ins {
                    if let Block::Para(np) = Arc::make_mut(n_arc) {
                        new_del_change |= clean_matched_para_revisions(op, np, orig_rev_len, compare_del);
                    }
                }
            }
            (Some(Block::Table(ot)), Block::Table(nt)) => {
                let needs_self = nt.props.fmt_change.is_some()
                    || controls_have_revisions(&nt.controls)
                    || nt.rows.iter().any(|r| {
                        r.props.fmt_change.is_some()
                            || r.props.exceptions.as_deref().is_some_and(|e| e.fmt_change.is_some())
                            || controls_have_revisions(&r.controls)
                            || r.cells
                                .iter()
                                .any(|c| c.props.fmt_change.is_some() || c.props.merge_change.is_some() || controls_have_revisions(&c.controls))
                    });
                let needs_descend = block_has_revisions(n_arc) || o_opt.is_some_and(block_has_revisions);
                if !needs_self && !needs_descend {
                    continue;
                }
                let Block::Table(nt) = Arc::make_mut(n_arc) else { continue };
                nt.props.fmt_change = None;
                clear_controls_revisions(&mut nt.controls);
                let same_rows = ot.rows.len() == nt.rows.len();
                for (r_idx, row) in nt.rows.iter_mut().enumerate() {
                    row.props.fmt_change = None;
                    if let Some(ex) = row.props.exceptions.as_deref_mut() {
                        ex.fmt_change = None;
                    }
                    clear_controls_revisions(&mut row.controls);
                    let o_row = same_rows.then(|| ot.rows.get(r_idx)).flatten();
                    let same_cells = o_row.is_some_and(|or| or.cells.len() == row.cells.len());
                    for (c_idx, cell) in row.cells.iter_mut().enumerate() {
                        cell.props.fmt_change = None;
                        cell.props.merge_change = None;
                        clear_controls_revisions(&mut cell.controls);
                        let o_cell = same_cells.then(|| o_row.and_then(|or| or.cells.get(c_idx))).flatten();
                        let same_blocks = o_cell.is_some_and(|oc| oc.blocks.len() == cell.blocks.len());
                        for (b_idx, cb) in cell.blocks.iter_mut().enumerate() {
                            let ob = same_blocks.then(|| o_cell.and_then(|oc| oc.blocks.get(b_idx)).map(|x| &**x)).flatten();
                            stack.push((ob, cb));
                        }
                    }
                }
            }
            _ => {
                new_del_change |= clean_revised_block_revisions(n_arc, Some(compare_del));
            }
        }
    }
    new_del_change
}

/// Compare Documents: record how paragraph `new` (the revised version, same text) is formatted
/// differently from `old` as tracked formatting changes by `author`. Pre-existing foreign
/// formatting revision records on `new` are cleared before comparison, while valid original-side
/// formatting records (`rev < orig_rev_len`) are preserved when live formatting matches. Returns
/// whether Compare recorded at least one new formatting difference.
pub(crate) fn compare_formatting_in(
    old: &Paragraph,
    new: &mut Paragraph,
    revisions: &mut Vec<Revision>,
    orig_rev_len: usize,
    author: &str,
    date: &str,
) -> bool {
    clear_para_fmt_revisions(new);
    let mut r = Recorder {
        author: author.to_string(),
        date: date.to_string(),
        before: &[],
        revisions,
        rid: None,
        keep_section_refs: true,
        clear_table_prior: false,
        compare_mode: true,
        orig_rev_len,
        recorded: false,
    };
    r.para(old, new);
    r.recorded
}

/// Convenience wrapper for [`compare_formatting_in`] when all existing entries in `revisions`
/// belong to the original document.
#[cfg(test)]
pub(crate) fn compare_formatting(old: &Paragraph, new: &mut Paragraph, revisions: &mut Vec<Revision>, author: &str, date: &str) {
    let orig_rev_len = revisions.len();
    compare_formatting_in(old, new, revisions, orig_rev_len, author, date);
}

/// Compare Documents: record how block `new` (the revised version) is formatted differently from
/// `old` as tracked formatting changes by `author`: a paragraph's runs, mark, properties, and
/// embedded section, or a matched table's, rows' and cells' properties (`w:sectPrChange`,
/// `w:tblPrChange`, `w:trPrChange`, `w:tcPrChange`). Pre-existing foreign formatting revision
/// records on `new` (at any nesting depth) are cleared before comparison; valid original-side
/// paragraph formatting records (`rev < orig_rev_len`) are preserved when live formatting matches,
/// while table-family `fmt_change` records are emitted only for actual stripped-property
/// differences. Returns whether Compare recorded at least one new formatting difference.
pub(crate) fn compare_block_in(
    old: &Arc<Block>,
    new: &mut Arc<Block>,
    depth: usize,
    revisions: &mut Vec<Revision>,
    orig_rev_len: usize,
    author: &str,
    date: &str,
) -> bool {
    clear_block_fmt_revisions(new);
    let mut r = Recorder {
        author: author.to_string(),
        date: date.to_string(),
        before: &[],
        revisions,
        rid: None,
        keep_section_refs: true,
        clear_table_prior: true,
        compare_mode: true,
        orig_rev_len,
        recorded: false,
    };
    r.block(old, new, depth);
    r.recorded
}

/// Convenience wrapper for [`compare_block_in`] when all existing entries in `revisions` belong
/// to the original document.
#[cfg(test)]
pub(crate) fn compare_block(old: &Arc<Block>, new: &mut Arc<Block>, depth: usize, revisions: &mut Vec<Revision>, author: &str, date: &str) {
    let orig_rev_len = revisions.len();
    compare_block_in(old, new, depth, revisions, orig_rev_len, author, date);
}

/// Compare Documents: record how the final section `new` (the revised version) is formatted
/// differently from `old` as a tracked formatting change by `author`. Returns whether the
/// section's properties differ (the caller takes the revised section then).
pub(crate) fn compare_section(old: &SectionProps, new: &mut SectionProps, revisions: &mut Vec<Revision>, author: &str, date: &str) -> bool {
    let (fb, fa) = (strip_section(old), strip_section(new));
    if fb == fa {
        new.fmt_change = None;
        return false;
    }
    let mut r = Recorder {
        author: author.to_string(),
        date: date.to_string(),
        before: &[],
        revisions,
        rid: None,
        keep_section_refs: false,
        clear_table_prior: false,
        compare_mode: true,
        orig_rev_len: 0,
        recorded: false,
    };
    new.fmt_change = PropChange::boxed(r.rid(), fb);
    true
}

/// The properties a change sets, as the Style Inspector lists them: `[{"prop", "value"}]` in
/// field order; a switch turned off is `false`, a value removed is `null`.
pub fn diff<T: Serialize>(old: &T, new: &T) -> Vec<Value> {
    let (Ok(Value::Object(o)), Ok(Value::Object(n))) = (serde_json::to_value(old), serde_json::to_value(new)) else { return Vec::new() };
    let mut out = Vec::new();
    for (k, v) in &n {
        if o.get(k) != Some(v) {
            out.push(json!({"prop": k, "value": v}));
        }
    }
    for (k, v) in &o {
        if !n.contains_key(k) {
            out.push(json!({"prop": k, "value": if v.is_boolean() { json!(false) } else { Value::Null }}));
        }
    }
    out
}

/// The properties a run's (or paragraph mark's) change set.
pub fn char_diff(c: &CharProps) -> Vec<Value> {
    c.fmt_change.as_ref().map(|ch| diff(&ch.old.formatting(), &c.formatting())).unwrap_or_default()
}

/// The properties a paragraph's change set.
pub fn para_diff(p: &ParaProps) -> Vec<Value> {
    p.fmt_change.as_ref().map(|ch| diff(&ch.old.formatting(), &p.formatting())).unwrap_or_default()
}

/// A style's paragraph/run property changes, grouped by revision. A single style edit normally
/// shares one revision; foreign DOCX may attribute the two property carriers independently.
pub fn style_diffs(st: &Style) -> Vec<(u32, Vec<Value>)> {
    let mut out: Vec<(u32, Vec<Value>)> = Vec::new();
    for (rev, prop, value) in [
        st.para_change.as_ref().map(|ch| (ch.rev, "para", diff(&ch.old.formatting(), &st.para.formatting()))),
        st.chr_change.as_ref().map(|ch| (ch.rev, "chr", diff(&ch.old.formatting(), &st.chr.formatting()))),
    ]
    .into_iter()
    .flatten()
    {
        let item = json!({"prop": prop, "value": value});
        if let Some((_, props)) = out.iter_mut().find(|(r, _)| *r == rev) {
            props.push(item);
        } else {
            out.push((rev, vec![item]));
        }
    }
    out
}

/// A section's change: the properties it set.
pub fn section_diff(s: &SectionProps) -> Vec<Value> {
    let strip = |s: &SectionProps| SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() };
    s.fmt_change.as_ref().map(|ch| diff(&strip(&ch.old), &strip(s))).unwrap_or_default()
}

/// "Formatted: Bold, Not italic, Size: 14" — the change in plain English, for agents.
pub fn describe(props: &[Value]) -> String {
    let items: Vec<String> = props
        .iter()
        .map(|d| {
            let label = words(d["prop"].as_str().unwrap_or(""));
            match &d["value"] {
                Value::Bool(true) => label,
                Value::Bool(false) => format!("Not {}", label.to_lowercase()),
                Value::Null => format!("{label}: (default)"),
                Value::String(s) => format!("{label}: {s}"),
                Value::Number(n) => {
                    let x = n.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0);
                    let t = format!("{x:.2}");
                    format!("{label}: {}", t.trim_end_matches('0').trim_end_matches('.'))
                }
                v => format!("{label}: {v}"),
            }
        })
        .collect();
    if items.is_empty() { "Formatted".into() } else { format!("Formatted: {}", items.join(", ")) }
}

/// `indentLeft` → `Indent left`.
fn words(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for (i, c) in s.chars().take(64).enumerate() {
        if i == 0 {
            out.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Accept (drop the record) or reject (restore the old formatting) a run's change.
pub fn resolve_char(c: &mut CharProps, accept: bool) {
    let Some(ch) = c.fmt_change.take() else { return };
    if !accept {
        *c = CharProps { link: c.link.take(), ins: c.ins, del: c.del, ..ch.old.formatting() };
    }
}

/// Accept or reject a paragraph's change (its list numbering change goes with it).
pub fn resolve_para(p: &mut ParaProps, accept: bool) {
    p.num_change = None;
    let Some(ch) = p.fmt_change.take() else { return };
    if !accept {
        *p = ch.old.formatting();
    }
}

/// Recompute paragraph list numbering for styles that inherit numbering from a based-on style,
/// returning the ids of styles whose numbering changed. Runs in `O(S * depth + n log n)` time.
pub(crate) fn recompute_inherited_numbering(sheet: &mut StyleSheet) -> Vec<String> {
    let mut inheriting: Vec<usize> =
        (0..sheet.styles.len()).filter(|&i| sheet.styles[i].numbering_from_base && sheet.styles[i].para.numbering.is_some()).collect();
    if inheriting.is_empty() {
        return Vec::new();
    }

    const MAX_CHAIN: usize = 32;
    let parent: Vec<Option<usize>> = {
        let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(sheet.styles.len());
        for (i, st) in sheet.styles.iter().enumerate() {
            by_id.entry(st.id.as_str()).or_insert(i);
        }
        sheet.styles.iter().map(|st| st.based_on.as_deref().and_then(|b| by_id.get(b).copied())).collect()
    };

    let depth_of = |start: usize| -> usize {
        let mut cur = start;
        let mut visited = [usize::MAX; MAX_CHAIN];
        visited[0] = cur;
        let mut seen = 1usize;
        while let Some(p) = parent.get(cur).copied().flatten() {
            if seen >= MAX_CHAIN || visited[..seen].contains(&p) {
                return usize::MAX;
            }
            visited[seen] = p;
            seen += 1;
            cur = p;
        }
        seen
    };
    inheriting.sort_by_cached_key(|&i| depth_of(i));

    let mut changed = Vec::new();
    for i in inheriting {
        let Some(level) = sheet.styles.get(i).and_then(|s| s.para.numbering).map(|n| n.level) else { continue };
        let Some(base_idx) = parent.get(i).copied().flatten() else { continue };
        let mut cur = Some(base_idx);
        let mut visited = [usize::MAX; MAX_CHAIN];
        let mut seen = 0usize;
        let mut found_num = None;
        while let Some(idx) = cur {
            if seen >= MAX_CHAIN || visited[..seen].contains(&idx) {
                break;
            }
            visited[seen] = idx;
            seen += 1;
            if let Some(st) = sheet.styles.get(idx)
                && !st.numbering_from_base
                && let Some(n) = st.para.numbering
            {
                found_num = Some(n.num);
                break;
            }
            cur = parent.get(idx).copied().flatten();
        }
        let next = found_num.map(|num| NumRef { num, level });
        if let Some(st) = sheet.styles.get_mut(i)
            && st.para.numbering != next
        {
            st.para.numbering = next;
            changed.push(st.id.clone());
        }
    }
    changed
}

/// Accept or reject every table, row, cell and section change in `blocks` (paragraph changes
/// are resolved with their text).
pub fn resolve_containers(blocks: &mut Blocks, accept: bool, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for b in blocks.iter_mut() {
        let needs = match &**b {
            Block::Para(p) => p.section.as_ref().is_some_and(|s| s.fmt_change.is_some()),
            Block::Table(_) => true,
        };
        if !needs {
            continue;
        }
        match Arc::make_mut(b) {
            Block::Para(p) => {
                if let Some(s) = p.section.as_deref_mut() {
                    resolve_section(s, accept);
                    p.touch();
                }
            }
            Block::Table(t) => {
                resolve_table(t, accept);
                for r in &mut t.rows {
                    resolve_row(r, accept);
                    for c in &mut r.cells {
                        resolve_cell(c, accept);
                        resolve_containers(&mut c.blocks, accept, depth + 1);
                    }
                }
            }
        }
    }
}

/// Accept or reject a table's own change (not its rows' or cells').
pub fn resolve_table(t: &mut Table, accept: bool) {
    if let Some(ch) = t.props.fmt_change.take().filter(|_| !accept) {
        t.props = TableProps { fmt_change: None, ..ch.old };
    }
}

/// Accept or reject a row's change. Grid offsets are the table's structure, not formatting: they
/// stay.
pub fn resolve_row(r: &mut Row, accept: bool) {
    if let Some(ch) = r.props.fmt_change.take().filter(|_| !accept) {
        r.props = RowProps {
            fmt_change: None,
            grid_before: r.props.grid_before,
            w_before: r.props.w_before,
            grid_after: r.props.grid_after,
            w_after: r.props.w_after,
            ..ch.old
        };
    }
}

/// Accept or reject a cell's changes. Merges are the table's structure, not formatting: they stay.
/// A tracked merge or split of the cell is dropped either way, its cells left as they are (Word
/// for Windows).
pub fn resolve_cell(c: &mut Cell, accept: bool) {
    c.props.merge_change = None;
    if let Some(ch) = c.props.fmt_change.take().filter(|_| !accept) {
        c.props = CellProps { fmt_change: None, merge_change: None, span: c.props.span, vmerge: c.props.vmerge, ..ch.old };
    }
}

/// Accept or reject a style definition change.
pub fn resolve_style(st: &mut Style, accept: bool) {
    if let Some(ch) = st.para_change.take().filter(|_| !accept) {
        st.para = ch.old;
    }
    if let Some(ch) = st.chr_change.take().filter(|_| !accept) {
        st.chr = ch.old;
    }
}

/// Accept or reject one revision's property changes in a style definition (in a file the paragraph
/// and run properties can carry different revisions).
pub fn resolve_style_rev(st: &mut Style, rev: u32, accept: bool) {
    if let Some(ch) = st.para_change.take_if(|ch| ch.rev == rev).filter(|_| !accept) {
        st.para = ch.old;
    }
    if let Some(ch) = st.chr_change.take_if(|ch| ch.rev == rev).filter(|_| !accept) {
        st.chr = ch.old;
    }
}

/// Accept or reject a section's change (its headers and footers stay).
pub fn resolve_section(s: &mut SectionProps, accept: bool) {
    let Some(ch) = s.fmt_change.take() else { return };
    if !accept {
        let (headers, footers) = (std::mem::take(&mut s.headers), std::mem::take(&mut s.footers));
        *s = SectionProps { headers, footers, fmt_change: None, ..ch.old };
    }
}

/// A table's, row's or cell's change: the properties it set.
pub fn table_diff(t: &TableProps) -> Vec<Value> {
    t.fmt_change
        .as_ref()
        .map(|ch| diff(&TableProps { fmt_change: None, ..ch.old.clone() }, &TableProps { fmt_change: None, ..t.clone() }))
        .unwrap_or_default()
}
pub fn row_diff(r: &RowProps) -> Vec<Value> {
    r.fmt_change.as_ref().map(|ch| diff(&strip_row(&ch.old), &strip_row(r))).unwrap_or_default()
}
pub fn cell_diff(c: &CellProps) -> Vec<Value> {
    c.fmt_change
        .as_ref()
        .map(|ch| {
            diff(
                &CellProps { fmt_change: None, merge_change: None, ..ch.old.clone() },
                &CellProps { fmt_change: None, merge_change: None, ..c.clone() },
            )
        })
        .unwrap_or_default()
}
