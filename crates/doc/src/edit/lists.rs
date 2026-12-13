//! Indexed list-definition adoption across blocks and stories.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::numbering::{AbstractNum, Level, Num, Numbering};
use crate::props::{CharProps, NumRef};
use crate::{Block, Document};

use super::{each_para, each_para_mut};

/// Whether two abstract list definitions agree on every field apart from their own `id`.
fn same_abs(a: &AbstractNum, b: &AbstractNum) -> bool {
    a.levels == b.levels && a.name == b.name && a.nsid == b.nsid && a.tmpl == b.tmpl && a.multi_level_type == b.multi_level_type
}

/// Hashes an `f32` compatibly with IEEE-754 equality (`-0.0 == 0.0`).
fn hash_f32<H: Hasher>(h: &mut H, v: f32) {
    let bits = if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() };
    bits.hash(h);
}

/// Hashes an `Option<f32>` compatibly with IEEE-754 equality.
fn hash_opt_f32<H: Hasher>(h: &mut H, v: Option<f32>) {
    v.is_some().hash(h);
    if let Some(x) = v {
        hash_f32(h, x);
    }
}

/// Hashes character formatting fields compatibly with [`CharProps::eq`].
fn hash_char_props<H: Hasher>(h: &mut H, fmt: &CharProps) {
    fmt.style.hash(h);
    fmt.font.hash(h);
    fmt.sym_font.hash(h);
    hash_opt_f32(h, fmt.size);
    fmt.bold.hash(h);
    fmt.italic.hash(h);
    fmt.underline.hash(h);
    fmt.underline_color.hash(h);
    fmt.strike.hash(h);
    fmt.double_strike.hash(h);
    fmt.color.hash(h);
    fmt.highlight.hash(h);
    fmt.shading.hash(h);
    fmt.vert_align.hash(h);
    fmt.caps.hash(h);
    fmt.small_caps.hash(h);
    fmt.hidden.hash(h);
    hash_opt_f32(h, fmt.spacing);
    hash_opt_f32(h, fmt.scale);
    hash_opt_f32(h, fmt.position);
    fmt.lang.hash(h);
    fmt.link.hash(h);
}

/// Hashes a [`Level`] compatibly with [`Level::eq`].
fn hash_level<H: Hasher>(h: &mut H, l: &Level) {
    l.start.hash(h);
    l.format.hash(h);
    l.text.hash(h);
    std::mem::discriminant(&l.align).hash(h);
    hash_f32(h, l.indent);
    hash_f32(h, l.hanging);
    l.suffix.hash(h);
    hash_char_props(h, &l.chr);
    l.restart.hash(h);
    l.restart_after.hash(h);
    hash_opt_f32(h, l.tab);
    l.legal.hash(h);
    l.style.hash(h);
}

/// Hashes an [`AbstractNum`] definition (ignoring its `id`) compatibly with [`same_abs`].
fn hash_abstract_def(a: &AbstractNum) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    a.name.hash(&mut h);
    a.nsid.hash(&mut h);
    a.tmpl.hash(&mut h);
    a.multi_level_type.hash(&mut h);
    a.levels.len().hash(&mut h);
    for l in &a.levels {
        hash_level(&mut h, l);
    }
    h.finish()
}

/// Hashes a list equivalence key `(abs_class, start_overrides, level_overrides)`.
fn hash_num_key(abs_class: Option<usize>, start_overrides: &[(u8, u32)], level_overrides: &[(u8, Level)]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    abs_class.hash(&mut h);
    start_overrides.hash(&mut h);
    level_overrides.len().hash(&mut h);
    for (lvl, def) in level_overrides {
        lvl.hash(&mut h);
        hash_level(&mut h, def);
    }
    h.finish()
}

/// O(1) amortized free-ID allocator matching [`crate::parts::free_id`] semantics (including
/// wrap-around gap scanning when `u32::MAX` is occupied).
struct IdPool {
    min: u32,
    largest: Option<u32>,
    used: HashSet<u32>,
    next_gap: u32,
}

impl IdPool {
    fn new(min: u32, ids: impl Iterator<Item = u32>) -> Self {
        let mut largest: Option<u32> = None;
        let mut used = HashSet::new();
        for id in ids {
            largest = Some(largest.map_or(id, |l| l.max(id)));
            if id >= min {
                used.insert(id);
            }
        }
        Self { min, largest, used, next_gap: min }
    }

    fn alloc(&mut self) -> Option<u32> {
        let id = match self.largest {
            None => self.min,
            Some(l) => match l.checked_add(1) {
                Some(next) => next.max(self.min),
                None => {
                    while self.used.contains(&self.next_gap) {
                        self.next_gap = self.next_gap.checked_add(1)?;
                    }
                    let found = self.next_gap;
                    self.next_gap = self.next_gap.saturating_add(1);
                    found
                }
            },
        };
        self.largest = Some(self.largest.map_or(id, |l| l.max(id)));
        if id >= self.min {
            self.used.insert(id);
        }
        Some(id)
    }
}

/// Equivalence class of destination [`Num`] entries sharing the same abstract class and overrides.
struct ListClass {
    /// Index into `doc.numbering.nums` of the canonical representative.
    rep_num_idx: usize,
    /// Equivalence class of the representative's abstract (`None` when missing in destination).
    abs_class: Option<usize>,
    /// Sorted, deduplicated destination `Num::id`s in this class.
    available_ids: Vec<u32>,
    /// Monotonic cursor into `available_ids` for O(1) amortized minimum untaken selection.
    cursor: usize,
}

/// Indexed view of source and destination numbering built once per [`ListAdopter`].
struct ListAdoptIndex<'a> {
    src_nums: HashMap<u32, &'a Num>,
    src_abstracts: HashMap<u32, &'a AbstractNum>,
    /// Canonical destination `AbstractNum::id` for each abstract equivalence class.
    abs_class_ids: Vec<u32>,
    /// Index into `doc.numbering.abstracts` of each abstract class's representative.
    abs_rep_idx: Vec<usize>,
    /// Hash bucket of abstract definitions -> candidate abstract class indices.
    abs_buckets: HashMap<u64, Vec<usize>>,
    /// First-occurrence destination `AbstractNum::id` -> abstract class index.
    dst_abs_class_by_id: HashMap<u32, usize>,
    /// Destination list equivalence classes.
    list_classes: Vec<ListClass>,
    /// Hash bucket of `(abs_class, start_overrides, level_overrides)` -> candidate class indices.
    list_buckets: HashMap<u64, Vec<usize>>,
    /// Destination `Num::id` -> `(abs_class, index in doc.numbering.nums)` for O(1) same-ID checks.
    dst_nums_by_id: HashMap<u32, Vec<(Option<usize>, usize)>>,
    /// Destination `Num::id`s reserved for a matching same-ID entry in `src` (cross-story adoption).
    same_id_reserved: HashSet<u32>,
    /// Destination `Num::id`s already claimed by a source list (keeps source lists counting apart).
    taken: HashSet<u32>,
    abs_id_pool: IdPool,
    num_id_pool: IdPool,
}

impl<'a> ListAdoptIndex<'a> {
    fn build(doc: &Document, src: &'a Numbering, reserve_src_same_ids: bool, probes: &mut usize) -> Self {
        let mut src_nums = HashMap::with_capacity(src.nums.len());
        for n in &src.nums {
            src_nums.entry(n.id).or_insert(n);
        }
        let mut src_abstracts = HashMap::with_capacity(src.abstracts.len());
        for a in &src.abstracts {
            src_abstracts.entry(a.id).or_insert(a);
        }

        let mut abs_class_ids = Vec::new();
        let mut abs_rep_idx = Vec::new();
        let mut abs_buckets: HashMap<u64, Vec<usize>> = HashMap::new();
        let mut dst_abs_class_by_id = HashMap::with_capacity(doc.numbering.abstracts.len());

        for (idx, a) in doc.numbering.abstracts.iter().enumerate() {
            let hash = hash_abstract_def(a);
            let existing = abs_buckets.get(&hash).and_then(|cids| {
                cids.iter().copied().find(|&cid| {
                    *probes = probes.saturating_add(1);
                    abs_rep_idx.get(cid).and_then(|&ri| doc.numbering.abstracts.get(ri)).is_some_and(|rep| same_abs(rep, a))
                })
            });
            let cid = match existing {
                Some(cid) => cid,
                None => {
                    let cid = abs_class_ids.len();
                    abs_class_ids.push(a.id);
                    abs_rep_idx.push(idx);
                    abs_buckets.entry(hash).or_default().push(cid);
                    cid
                }
            };
            dst_abs_class_by_id.entry(a.id).or_insert(cid);
        }

        let mut list_classes: Vec<ListClass> = Vec::new();
        let mut list_buckets: HashMap<u64, Vec<usize>> = HashMap::new();
        let mut dst_nums_by_id: HashMap<u32, Vec<(Option<usize>, usize)>> = HashMap::with_capacity(doc.numbering.nums.len());

        for (idx, m) in doc.numbering.nums.iter().enumerate() {
            let abs_class = dst_abs_class_by_id.get(&m.abstract_id).copied();
            dst_nums_by_id.entry(m.id).or_default().push((abs_class, idx));
            let hash = hash_num_key(abs_class, &m.start_overrides, &m.level_overrides);
            let existing = list_buckets.get(&hash).and_then(|cids| {
                cids.iter().copied().find(|&cid| {
                    *probes = probes.saturating_add(1);
                    list_classes.get(cid).is_some_and(|cls| {
                        cls.abs_class == abs_class
                            && doc
                                .numbering
                                .nums
                                .get(cls.rep_num_idx)
                                .is_some_and(|rep| rep.start_overrides == m.start_overrides && rep.level_overrides == m.level_overrides)
                    })
                })
            });
            match existing {
                Some(cid) => {
                    if let Some(cls) = list_classes.get_mut(cid) {
                        cls.available_ids.push(m.id);
                    }
                }
                None => {
                    let cid = list_classes.len();
                    list_classes.push(ListClass { rep_num_idx: idx, abs_class, available_ids: vec![m.id], cursor: 0 });
                    list_buckets.entry(hash).or_default().push(cid);
                }
            }
        }
        for cls in &mut list_classes {
            cls.available_ids.sort_unstable();
            cls.available_ids.dedup();
        }

        let mut same_id_reserved = HashSet::new();
        if reserve_src_same_ids {
            for (&id, entries) in &dst_nums_by_id {
                let Some(&n) = src_nums.get(&id) else { continue };
                let src_abs = src_abstracts.get(&n.abstract_id).copied();
                let want_abs_class = match src_abs {
                    None => Some(None),
                    Some(a) => {
                        let h = hash_abstract_def(a);
                        abs_buckets
                            .get(&h)
                            .and_then(|cids| {
                                cids.iter().copied().find(|&cid| {
                                    *probes = probes.saturating_add(1);
                                    abs_rep_idx.get(cid).and_then(|&ri| doc.numbering.abstracts.get(ri)).is_some_and(|rep| same_abs(rep, a))
                                })
                            })
                            .map(Some)
                    }
                };
                let Some(want_abs_class) = want_abs_class else { continue };
                let matches = entries.iter().any(|&(m_abs_class, m_idx)| {
                    *probes = probes.saturating_add(1);
                    m_abs_class == want_abs_class
                        && doc
                            .numbering
                            .nums
                            .get(m_idx)
                            .is_some_and(|m| m.start_overrides == n.start_overrides && m.level_overrides == n.level_overrides)
                });
                if matches {
                    same_id_reserved.insert(id);
                }
            }
        }

        let abs_id_pool = IdPool::new(0, doc.numbering.abstracts.iter().map(|a| a.id));
        let num_id_pool = IdPool::new(1, doc.numbering.nums.iter().map(|m| m.id));
        Self {
            src_nums,
            src_abstracts,
            abs_class_ids,
            abs_rep_idx,
            abs_buckets,
            dst_abs_class_by_id,
            list_classes,
            list_buckets,
            dst_nums_by_id,
            same_id_reserved,
            taken: HashSet::new(),
            abs_id_pool,
            num_id_pool,
        }
    }

    fn find_abs_class(&self, doc: &Document, a: &AbstractNum, probes: &mut usize) -> Option<usize> {
        let hash = hash_abstract_def(a);
        self.abs_buckets.get(&hash).and_then(|cids| {
            cids.iter().copied().find(|&cid| {
                *probes = probes.saturating_add(1);
                self.abs_rep_idx.get(cid).and_then(|&ri| doc.numbering.abstracts.get(ri)).is_some_and(|rep| same_abs(rep, a))
            })
        })
    }

    fn register_new_abs(&mut self, abs_id: u32, rep_idx: usize, a: &AbstractNum) -> usize {
        let cid = self.abs_class_ids.len();
        self.abs_class_ids.push(abs_id);
        self.abs_rep_idx.push(rep_idx);
        self.abs_buckets.entry(hash_abstract_def(a)).or_default().push(cid);
        self.dst_abs_class_by_id.entry(abs_id).or_insert(cid);
        cid
    }
}

/// Reusable, indexed list-definition mapper that adopts list references from one source
/// [`Numbering`] table into a destination [`Document`] across multiple block slices and stories
/// (body, notes, headers, footers, and text boxes) in O(1) amortized work per distinct list.
///
/// Preserves independent counters (each destination list is claimed by at most one source list),
/// same-ID preference (across both single-batch and multi-story adoption), and reuse of equivalent
/// abstract definitions.
pub struct ListAdopter<'a> {
    src: &'a Numbering,
    reserve_src_same_ids: bool,
    index: Option<ListAdoptIndex<'a>>,
    map: HashMap<u32, u32>,
    definition_probes: usize,
}

impl<'a> ListAdopter<'a> {
    /// Creates a reusable adopter for adopting multiple stories from `src` into `doc`.
    /// Reserves destination list IDs that have an equivalent same-ID list in `src` so adopting
    /// stories in any order preserves same-ID preference.
    pub fn new(src: &'a Numbering) -> Self {
        Self { src, reserve_src_same_ids: true, index: None, map: HashMap::new(), definition_probes: 0 }
    }

    /// Creates a single-batch adopter for [`Document::adopt_lists`], where only IDs referenced by
    /// the single batch compete for same-ID matches.
    pub(super) fn single_batch(src: &'a Numbering) -> Self {
        Self { src, reserve_src_same_ids: false, index: None, map: HashMap::new(), definition_probes: 0 }
    }

    /// Number of abstract and list definition equality probes performed so far.
    pub fn definition_probes(&self) -> usize {
        self.definition_probes
    }

    /// Adopts list references in `blocks` into `doc` using the persistent indexed mapping.
    pub fn adopt_blocks(&mut self, doc: &mut Document, blocks: &mut [Arc<Block>]) {
        self.adopt_blocks_and_parts(doc, blocks, &[]);
    }

    /// Adopts list references across `blocks` and the stories named by `part_ids` in `doc.parts`
    /// together in one batch, reusing the indexed mapping across calls.
    pub fn adopt_blocks_and_parts(&mut self, doc: &mut Document, blocks: &mut [Arc<Block>], part_ids: &[u32]) {
        let mut used = BTreeSet::new();
        collect_used_nums(blocks, &mut used);
        for &pid in part_ids {
            if let Some(part) = doc.parts.get(&pid) {
                collect_used_nums(&part.blocks, &mut used);
            }
        }
        if used.is_empty() {
            return;
        }
        let unresolved: Vec<u32> = used.iter().copied().filter(|id| !self.map.contains_key(id)).collect();
        if !unresolved.is_empty() {
            if self.src.nums.is_empty() {
                for id in unresolved {
                    self.map.insert(id, 0);
                }
            } else {
                self.resolve_ids(doc, &unresolved);
            }
        }
        if used.iter().all(|id| self.map.get(id).copied() == Some(*id)) {
            return;
        }
        remap_blocks(blocks, &self.map);
        for &pid in part_ids {
            if let Some(part) = doc.parts.get_mut(&pid) {
                remap_blocks(&mut part.blocks, &self.map);
            }
        }
    }

    fn resolve_ids(&mut self, doc: &mut Document, unresolved: &[u32]) {
        let index = self.index.get_or_insert_with(|| ListAdoptIndex::build(doc, self.src, self.reserve_src_same_ids, &mut self.definition_probes));

        for same_id in [true, false] {
            for &id in unresolved {
                if self.map.contains_key(&id) {
                    continue;
                }
                let Some(&n) = index.src_nums.get(&id) else {
                    self.map.insert(id, 0);
                    continue;
                };
                let src_abs = index.src_abstracts.get(&n.abstract_id).copied();
                let src_abs_class: Option<Option<usize>> = match src_abs {
                    None => Some(None),
                    Some(a) => index.find_abs_class(doc, a, &mut self.definition_probes).map(Some),
                };

                if same_id {
                    if !index.taken.contains(&id)
                        && let Some(want_abs_class) = src_abs_class
                        && let Some(entries) = index.dst_nums_by_id.get(&id)
                    {
                        let matched = entries.iter().any(|&(m_abs_class, m_idx)| {
                            self.definition_probes = self.definition_probes.saturating_add(1);
                            m_abs_class == want_abs_class
                                && doc
                                    .numbering
                                    .nums
                                    .get(m_idx)
                                    .is_some_and(|m| m.start_overrides == n.start_overrides && m.level_overrides == n.level_overrides)
                        });
                        if matched {
                            self.map.insert(id, id);
                            index.taken.insert(id);
                        }
                    }
                    continue;
                }

                // Fallback: claim the smallest untaken, unreserved destination list with the same definition.
                if let Some(want_abs_class) = src_abs_class {
                    let hash = hash_num_key(want_abs_class, &n.start_overrides, &n.level_overrides);
                    let matched_cid = index.list_buckets.get(&hash).and_then(|cids| {
                        cids.iter().copied().find(|&cid| {
                            self.definition_probes = self.definition_probes.saturating_add(1);
                            index.list_classes.get(cid).is_some_and(|cls| {
                                cls.abs_class == want_abs_class
                                    && doc
                                        .numbering
                                        .nums
                                        .get(cls.rep_num_idx)
                                        .is_some_and(|rep| rep.start_overrides == n.start_overrides && rep.level_overrides == n.level_overrides)
                            })
                        })
                    });
                    if let Some(cid) = matched_cid
                        && let Some(cls) = index.list_classes.get_mut(cid)
                    {
                        while let Some(&cand) = cls.available_ids.get(cls.cursor) {
                            cls.cursor = cls.cursor.saturating_add(1);
                            if !index.taken.contains(&cand) && !index.same_id_reserved.contains(&cand) {
                                self.map.insert(id, cand);
                                index.taken.insert(cand);
                                break;
                            }
                        }
                        if self.map.contains_key(&id) {
                            continue;
                        }
                    }
                }

                // A list whose definition `src` lacks shows no numbers there: none here either,
                // rather than a definition of this document that has the same id.
                let Some(a) = src_abs else {
                    self.map.insert(id, 0);
                    continue;
                };

                let abstract_id = match src_abs_class {
                    Some(Some(cid)) => index.abs_class_ids.get(cid).copied(),
                    _ => index.abs_id_pool.alloc().inspect(|&fresh_abs| {
                        let dst = Arc::make_mut(&mut doc.numbering);
                        let rep_idx = dst.abstracts.len();
                        dst.abstracts.push(AbstractNum { id: fresh_abs, ..a.clone() });
                        index.register_new_abs(fresh_abs, rep_idx, a);
                    }),
                };
                let fresh = index.num_id_pool.alloc();
                let (Some(abstract_id), Some(fresh)) = (abstract_id, fresh) else {
                    self.map.insert(id, 0);
                    continue;
                };
                Arc::make_mut(&mut doc.numbering).nums.push(Num { id: fresh, abstract_id, ..n.clone() });
                self.map.insert(id, fresh);
                index.taken.insert(fresh);
            }
        }
    }
}

fn collect_used_nums(blocks: &[Arc<Block>], used: &mut BTreeSet<u32>) {
    for b in blocks {
        each_para(b, 0, &mut |p| {
            let old = p.props.fmt_change.as_ref().and_then(|c| c.old.numbering);
            used.extend(p.props.numbering.iter().chain(old.iter()).map(|n| n.num).filter(|n| *n != 0));
        });
    }
}

fn remap_blocks(blocks: &mut [Arc<Block>], map: &HashMap<u32, u32>) {
    let remap = |n: &mut Option<NumRef>| {
        if let Some(n) = n.as_mut()
            && let Some(&to) = map.get(&n.num)
        {
            n.num = to;
        }
    };
    for b in blocks.iter_mut() {
        let mut refers = false;
        each_para(b, 0, &mut |p| refers |= p.props.numbering.is_some_and(|n| n.num != 0) || p.props.fmt_change.is_some());
        if !refers {
            continue;
        }
        each_para_mut(Arc::make_mut(b), 0, &mut |p| {
            remap(&mut p.props.numbering);
            if let Some(c) = p.props.fmt_change.as_mut() {
                remap(&mut c.old.numbering);
            }
            p.touch();
        });
    }
}
