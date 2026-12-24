//! Crate-internal unit and direct tests for the #10795 Opus B length cut
//! (`MAX_TRACKED_DISPLAY_LEN = 256`).
//!
//! Covers O4 (table exemption floor + failing overlength control), direct O3
//! rows (controlling E:233 synthetic lifetime replacement, U-2 stand-alone map
//! forced-hash control, Dup-1, M2-d/f, digits including 0 and `u32::MAX`, `u32`
//! overflow, uncertainty promotion at 1,025), direct O7 behaviour-fault guards,
//! L-11/L-12 small-budget note matrices, L-9 multiplicity and small per-rule
//! caps, and exact 255/256/257 structure assertions around both caps.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io::{Cursor, Write};

use quick_xml::Error as QuickXmlError;
use quick_xml::events::Event;
use quick_xml::name::{Namespace, NamespaceError, NamespaceResolver, PrefixDeclaration, QName, ResolveResult};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::grammar::{DtdTaint, ElementEvent, GrammarAttrValue, GrammarScope, GrammarWalk, MAX_TRACKED_DISPLAY_LEN};
use crate::model::{ELEMENTS, TRANSITIONAL_TYPES, TYPES};
use crate::scan::{PartRole, scan_part};
use crate::xml::{XmlReader, resolve_element};
use crate::{Acc, Limits, NS_W, Verdict, validate_bytes_limited};

const BAD: &str = r#"<w:numFmt w:val="other-format"/>"#;
const PART: &str = "word/document.xml";

fn k4_text(part: &str) -> String {
    format!(
        "{part} has an unmodelled element name longer than {MAX_TRACKED_DISPLAY_LEN} bytes; such names take no distinct-name slots and, below the root, show [?], not a sibling number"
    )
}

fn plain_ev<'a>(ns: Option<&'a [u8]>, local: &'a str, ns_unknown: bool, unresolved: bool) -> ElementEvent<'a> {
    ElementEvent {
        ns,
        local,
        is_alt: false,
        unresolved,
        ns_unknown,
        suppressed: false,
        numfmt_val: &GrammarAttrValue::Missing,
        mc_process_active: false,
    }
}

fn bad_numfmt_ev(val: &GrammarAttrValue) -> ElementEvent<'_> {
    ElementEvent {
        ns: Some(NS_W.as_bytes()),
        local: "numFmt",
        is_alt: false,
        unresolved: false,
        ns_unknown: false,
        suppressed: false,
        numfmt_val: val,
        mc_process_active: false,
    }
}

fn verify_table_names_within_bound(names: impl Iterator<Item = &'static str>, bound: usize) -> Result<(usize, usize), (&'static str, usize)> {
    let mut count = 0usize;
    let mut max_len = 0usize;
    for name in names {
        count += 1;
        if name.len() > bound {
            return Err((name, name.len()));
        }
        if name.len() > max_len {
            max_len = name.len();
        }
    }
    Ok((count, max_len))
}

#[test]
fn o4_exemption_floor_guards_every_element_and_both_child_profiles() -> Result<(), String> {
    let (elem_count, elem_max) = verify_table_names_within_bound(ELEMENTS.iter().map(|e| e.name), MAX_TRACKED_DISPLAY_LEN)
        .map_err(|(n, l)| format!("element {n} len {l} > {MAX_TRACKED_DISPLAY_LEN}"))?;
    assert!(elem_count > 0);
    assert!(elem_max <= MAX_TRACKED_DISPLAY_LEN);

    let (strict_child_count, strict_max) =
        verify_table_names_within_bound(TYPES.iter().flat_map(|t| t.children.iter().map(|c| c.name)), MAX_TRACKED_DISPLAY_LEN)
            .map_err(|(n, l)| format!("strict child {n} len {l} > {MAX_TRACKED_DISPLAY_LEN}"))?;
    let (trans_child_count, trans_max) =
        verify_table_names_within_bound(TRANSITIONAL_TYPES.iter().flat_map(|t| t.children.iter().map(|c| c.name)), MAX_TRACKED_DISPLAY_LEN)
            .map_err(|(n, l)| format!("transitional child {n} len {l} > {MAX_TRACKED_DISPLAY_LEN}"))?;
    assert!(strict_child_count > 0 && trans_child_count > 0);
    assert!(strict_max <= MAX_TRACKED_DISPLAY_LEN);
    assert!(trans_max <= MAX_TRACKED_DISPLAY_LEN);

    // Failing overlength control: a 257-byte synthetic literal must be rejected.
    let synthetic_over = "x".repeat(MAX_TRACKED_DISPLAY_LEN + 1);
    let check_dyn = |s: &str| s.len() <= MAX_TRACKED_DISPLAY_LEN;
    assert!(ELEMENTS.iter().all(|e| check_dyn(e.name)));
    assert!(TYPES.iter().flat_map(|t| t.children).all(|c| check_dyn(c.name)));
    assert!(TRANSITIONAL_TYPES.iter().flat_map(|t| t.children).all(|c| check_dyn(c.name)));
    assert!(!check_dyn(&synthetic_over), "overlength control must fail guard");
    // Also exercise verify_table_names_within_bound rejection path with a smaller bound than actual max.
    let rejected = verify_table_names_within_bound(ELEMENTS.iter().map(|e| e.name), elem_max - 1);
    assert!(rejected.is_err(), "guard must reject literal above bound");
    let rejected_child = verify_table_names_within_bound(TYPES.iter().flat_map(|t| t.children.iter().map(|c| c.name)), strict_max - 1);
    assert!(rejected_child.is_err(), "child guard must reject literal above bound");
    Ok(())
}

#[test]
fn o7_segment_clipping_true_len_utf8_boundaries_and_stop_on_cut() {
    // Witness M3-c: 4093 * 'm' + 4-byte char ('\u{1F980}') + "[?]" => true_len 4100, cap 4096, len 4093.
    let m3c_local = format!("{}\u{1F980}", "m".repeat(4093));
    let (text, true_len, cap) = GrammarWalk::build_untracked_segment_for_test(None, &m3c_local, false, true);
    assert_eq!(true_len, 4100);
    assert_eq!(cap, 4096);
    assert_eq!(text.len(), 4093);
    assert!(text.bytes().all(|b| b == b'm'), "must stop at split char without appending [?]");

    // Witness M3-c in render_segments: true_len forces truncation instead of falsely fitting r/ + 4093 = 4095.
    let rendered = GrammarWalk::render_segments_for_test(&[("r", 1), (&text, true_len), ("w:numFmt[1]", 11)], 4096);
    assert_eq!(rendered, "r/...(truncated)");
    // Control proving true_len matters: without true_len (using text.len()), r/ + 4093 = 4095 would falsely fit.
    let broken_without_true_len = GrammarWalk::render_segments_for_test(&[("r", 1), (&text, text.len()), ("w:numFmt[1]", 11)], 4096);
    assert_ne!(broken_without_true_len, "r/...(truncated)");

    // Clark URI of 4092 ASCII bytes + 4-byte char: '{' + 4092 = 4093 appended, cap 4096, stops before split char.
    let mut clark_split = vec![b'a'; 4092];
    clark_split.extend_from_slice("\u{1F980}".as_bytes());
    let (ctext, ctrue, ccap) = GrammarWalk::build_untracked_segment_for_test(Some(&clark_split), "x", false, true);
    assert_eq!(ctrue, 1 + 4096 + 1 + 1 + 3);
    assert_eq!(ccap, 4096);
    assert_eq!(ctext.len(), 4093);
    assert!(ctext.starts_with('{') && ctext[1..].bytes().all(|b| b == b'a'));

    // Cut in local after fitting Clark URI: never appends [?] after a cut.
    let clark_fit = vec![b'u'; 4090];
    let local_cut = "m\u{1F980}z";
    let (ltext, ltrue, lcap) = GrammarWalk::build_untracked_segment_for_test(Some(&clark_fit), local_cut, false, true);
    assert_eq!(ltrue, 1 + 4090 + 1 + 6 + 3);
    assert_eq!(lcap, 4096);
    assert_eq!(ltext.len(), 4093);
    assert!(ltext.ends_with("}m"));

    // Cut in suffix: 4094-byte ASCII display + "[?]" => 4096 bytes ending in "[?".
    let suf_local = "s".repeat(4094);
    let (stext, strue, scap) = GrammarWalk::build_untracked_segment_for_test(None, &suf_local, false, true);
    assert_eq!(strue, 4097);
    assert_eq!(scap, 4096);
    assert_eq!(stext.len(), 4096);
    assert!(stext.ends_with("[?"));

    // Direct interior invalid UTF-8 bytes in URI: keep valid prefix and stop without panicking.
    let mut bad_uri = vec![b'z'; 300];
    bad_uri[10] = 0xFF;
    let (itext, itrue, icap) = GrammarWalk::build_untracked_segment_for_test(Some(&bad_uri), "x", false, true);
    assert_eq!(itrue, 300 + 2 + 1 + 3);
    assert_eq!(icap, 306);
    assert_eq!(itext, format!("{{{}", "z".repeat(10)));

    // Direct invalid tail past byte 4095: untouched and identical to valid tail.
    let mut valid_tail = vec![b'v'; 5000];
    let mut invalid_tail = valid_tail.clone();
    for b in &mut invalid_tail[4095..] {
        *b = 0xFF;
    }
    let (vt, vtr, vc) = GrammarWalk::build_untracked_segment_for_test(Some(&valid_tail), "x", false, true);
    let (it, itr, ic) = GrammarWalk::build_untracked_segment_for_test(Some(&invalid_tail), "x", false, true);
    assert_eq!((vt, vtr, vc), (it, itr, ic));
    assert_eq!(vc, 4096);
    valid_tail.clear();

    // Untracked Empty builds no segment.
    let mut walk = GrammarWalk::new(GrammarScope::Wml);
    let mut acc = Acc::default();
    walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc);
    let long_uri = vec![b'a'; 5000];
    walk.empty(&plain_ev(Some(&long_uri), "x", false, false), PART, &mut acc);
    // Parent frame stays on top with its original segment.
    assert_eq!(walk.top_segment().map(|(t, tl, _)| (t, tl)), Some(("w:document", 10)));
}

#[test]
fn direct_digits_including_zero_and_u32_max_overflow() {
    // Exercise the PRODUCTION formatter (`next_segment` via `GrammarWalk::open`) across every
    // required digit boundary in both exact `[n]` and lower-bound `[>=n]` modes (via DTD taint
    // AND via unresolved-local uncertainty), plus `u32::MAX` overflow, cap refusal, and Unknown.
    for (lb_mode, use_dtd, use_uncertain) in [("exact", false, false), ("dtd_lb", true, false), ("uncertain_lb", false, true)] {
        for (target_ord, expected_suffix) in [
            (1u32, if use_dtd || use_uncertain { "[>=1]" } else { "[1]" }),
            (9, if use_dtd || use_uncertain { "[>=9]" } else { "[9]" }),
            (10, if use_dtd || use_uncertain { "[>=10]" } else { "[10]" }),
            (99, if use_dtd || use_uncertain { "[>=99]" } else { "[99]" }),
            (100, if use_dtd || use_uncertain { "[>=100]" } else { "[100]" }),
            (u32::MAX, if use_dtd || use_uncertain { "[>=4294967295]" } else { "[4294967295]" }),
        ] {
            let mut walk = GrammarWalk::new(GrammarScope::Wml);
            let mut acc = Acc::default();
            if use_dtd {
                walk.note_doctype(DtdTaint::InternalSubset, PART, &mut acc);
            }
            walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc);
            if use_uncertain {
                walk.empty(&plain_ev(None, "x", true, true), PART, &mut acc);
            }
            if target_ord > 1 {
                walk.set_top_ordinal_for_test("x".to_string(), Some(target_ord - 1));
            }
            walk.open(&plain_ev(None, "x", false, false), PART, &mut acc);
            let expected = format!("x{expected_suffix}");
            assert_eq!(
                walk.top_segment().map(|(t, tl, _)| (t, tl)),
                Some((expected.as_str(), expected.len())),
                "production next_segment mismatch for mode={lb_mode} ord={target_ord}"
            );
            walk.close(PART, &mut acc);
        }

        // Direct 0 control: no scan produces ordinal 0; seeding `Some(0)` advances via
        // `checked_add(1)` in production `next_segment` to `[1]` / `[>=1]`.
        let mut w0 = GrammarWalk::new(GrammarScope::Wml);
        let mut a0 = Acc::default();
        if use_dtd {
            w0.note_doctype(DtdTaint::InternalSubset, PART, &mut a0);
        }
        w0.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut a0);
        if use_uncertain {
            w0.empty(&plain_ev(None, "x", true, true), PART, &mut a0);
        }
        w0.set_top_ordinal_for_test("x".to_string(), Some(0));
        w0.open(&plain_ev(None, "x", false, false), PART, &mut a0);
        let exp1 = if use_dtd || use_uncertain { "x[>=1]" } else { "x[1]" };
        assert_eq!(w0.top_segment().map(|(t, _, _)| t), Some(exp1));
        w0.close(PART, &mut a0);

        // Overflow from u32::MAX -> None renders `[?]` in both exact and lower-bound modes.
        let mut w_ov = GrammarWalk::new(GrammarScope::Wml);
        let mut a_ov = Acc::default();
        if use_dtd {
            w_ov.note_doctype(DtdTaint::InternalSubset, PART, &mut a_ov);
        }
        w_ov.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut a_ov);
        if use_uncertain {
            w_ov.empty(&plain_ev(None, "x", true, true), PART, &mut a_ov);
        }
        w_ov.set_top_ordinal_for_test("x".to_string(), Some(u32::MAX - 1));
        w_ov.open(&plain_ev(None, "x", false, false), PART, &mut a_ov);
        let exp_max = if use_dtd || use_uncertain { "x[>=4294967295]" } else { "x[4294967295]" };
        assert_eq!(w_ov.top_segment().map(|(t, _, _)| t), Some(exp_max));
        w_ov.close(PART, &mut a_ov);
        w_ov.open(&plain_ev(None, "x", false, false), PART, &mut a_ov);
        assert_eq!(w_ov.top_segment().map(|(t, _, _)| t), Some("x[?]"));
        w_ov.close(PART, &mut a_ov);

        // Unknown namespace renders `{?}x[?]` even in lower-bound mode.
        w_ov.open(&plain_ev(None, "x", true, false), PART, &mut a_ov);
        assert_eq!(w_ov.top_segment().map(|(t, _, _)| t), Some("{?}x[?]"));
        w_ov.close(PART, &mut a_ov);
    }

    // Cap refusal past 1,024 renders `[?]` even under DTD taint.
    let mut w_cap = GrammarWalk::new(GrammarScope::Wml);
    let mut a_cap = Acc::default();
    w_cap.note_doctype(DtdTaint::InternalSubset, PART, &mut a_cap);
    w_cap.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut a_cap);
    for i in 0..1024u32 {
        let f = format!("f{i}");
        w_cap.empty(&plain_ev(None, &f, false, false), PART, &mut a_cap);
    }
    w_cap.open(&plain_ev(None, "past_cap", false, false), PART, &mut a_cap);
    assert_eq!(w_cap.top_segment().map(|(t, _, _)| t), Some("past_cap[?]"));
    w_cap.close(PART, &mut a_cap);
}

struct ConstHasher;
impl Hasher for ConstHasher {
    fn finish(&self) -> u64 {
        0x55AA_55AA_55AA_55AA
    }
    fn write(&mut self, _bytes: &[u8]) {}
}

#[derive(Clone, Copy)]
struct ConstBuildHasher;
impl BuildHasher for ConstBuildHasher {
    type Hasher = ConstHasher;
    fn build_hasher(&self) -> ConstHasher {
        ConstHasher
    }
}

#[test]
fn direct_u2_standalone_forced_hash_collision_control() {
    // N10: two short names forced to identical hash never merge.
    let mut map: HashMap<String, Option<u32>, ConstBuildHasher> = HashMap::with_hasher(ConstBuildHasher);
    map.insert("{a}x".to_string(), Some(1));
    map.insert("{a}y".to_string(), Some(1));
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("{a}x"), Some(&Some(1)));
    assert_eq!(map.get("{a}y"), Some(&Some(1)));

    // N10+: 1,024 short names q: + 200*'n' + 0000..1023 (display "{a}" + 204 = 207 bytes).
    let mut n10p: HashMap<String, Option<u32>, ConstBuildHasher> = HashMap::with_hasher(ConstBuildHasher);
    let run = "n".repeat(200);
    for i in 0..1024u32 {
        let key = format!("{{a}}{run}{i:04}");
        assert_eq!(key.len(), 207);
        assert!(n10p.insert(key, Some(1)).is_none());
    }
    assert_eq!(n10p.len(), 1024);
    let last_key = format!("{{a}}{run}1023");
    if let Some(slot) = n10p.get_mut(&last_key) {
        *slot = slot.and_then(|c| c.checked_add(1));
    }
    assert_eq!(n10p.get(&last_key), Some(&Some(2)));
    let absent_key = format!("{{a}}{run}9999");
    assert!(!n10p.contains_key(&absent_key));
}

fn check_resolver_bound(res: &NamespaceResolver, qname: &[u8], expected_ns: Option<&[u8]>) {
    let (resolved, _) = resolve_element(res, QName(qname));
    match (resolved, expected_ns) {
        (ResolveResult::Bound(ns), Some(exp)) => assert_eq!(ns.as_ref(), exp),
        (ResolveResult::Unknown(_), None) => {}
        _ => assert!(false_is_unreachable_guard(false), "unexpected resolve result for {:?}", String::from_utf8_lossy(qname)),
    }
}

fn false_is_unreachable_guard(ok: bool) -> bool {
    ok
}

fn run_f2_synthetic_lifetime(a_val: &str, bare_first: bool, expect_long: bool) -> Result<(), String> {
    let t_uri = format!("{a_val}}}z");
    let q_uri = a_val.to_string();
    let p_uri = format!("{a_val}}}b");
    let key_c = format!("{{{p_uri}}}c");
    let key_d = format!("{{{p_uri}}}d");
    let bare_c = format!("{{{p_uri}}}c");
    let bare_d = format!("{{{p_uri}}}d");

    // Three fresh resolver instances, set_level(1) before add so pop releases the binding.
    let mut res_t = NamespaceResolver::default();
    res_t.set_level(1);
    res_t.add(PrefixDeclaration::Named(b"t"), Namespace(t_uri.as_bytes())).map_err(|e| format!("add t: {e}"))?;

    let mut res_q = NamespaceResolver::default();
    res_q.set_level(1);
    res_q.add(PrefixDeclaration::Named(b"q"), Namespace(q_uri.as_bytes())).map_err(|e| format!("add q: {e}"))?;

    let mut res_p = NamespaceResolver::default();
    res_p.set_level(1);
    res_p.add(PrefixDeclaration::Named(b"p"), Namespace(p_uri.as_bytes())).map_err(|e| format!("add p: {e}"))?;

    let mut walk = GrammarWalk::new(GrammarScope::Wml);
    let mut acc = Acc::default();
    let bad_val = GrammarAttrValue::Present("other-format".to_string());

    // Live w:document walk parent.
    walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc);

    // First admission: either p:c, p:d with p=a}b or bare {a}b}c, {a}b}d.
    if bare_first {
        walk.empty(&plain_ev(None, &bare_c, false, false), PART, &mut acc);
        walk.empty(&plain_ev(None, &bare_d, false, false), PART, &mut acc);
    } else {
        let (rp_c, lp_c) = resolve_element(&res_p, QName(b"p:c"));
        let ResolveResult::Bound(ns_c) = rp_c else {
            return Err("p:c not bound".to_string());
        };
        let local_c = std::str::from_utf8(lp_c.as_ref()).map_err(|e| e.to_string())?;
        walk.empty(&plain_ev(Some(ns_c.as_ref()), local_c, false, false), PART, &mut acc);

        let (rp_d, lp_d) = resolve_element(&res_p, QName(b"p:d"));
        let ResolveResult::Bound(ns_d) = rp_d else {
            return Err("p:d not bound".to_string());
        };
        let local_d = std::str::from_utf8(lp_d.as_ref()).map_err(|e| e.to_string())?;
        walk.empty(&plain_ev(Some(ns_d.as_ref()), local_d, false, false), PART, &mut acc);
    }

    let check_parent_structures = |w: &GrammarWalk, expected_ord: u32, expected_total: u32| {
        let ord = w.top_ordinal_map();
        let bud = w.top_budget_counts();
        assert_eq!(w.top_budget_total(), Some(expected_total));
        if expect_long {
            assert_eq!(ord.map(HashMap::len), Some(0));
            assert_eq!(bud.map(<[_]>::len), Some(0));
            assert!(w.long_noted());
        } else {
            assert_eq!(ord.and_then(|m| m.get(&key_c)), Some(&Some(expected_ord)));
            assert_eq!(ord.and_then(|m| m.get(&key_d)), Some(&Some(expected_ord)));
            assert_eq!(bud.map(<[_]>::len), Some(2));
            assert!(bud.is_some_and(|b| b.iter().any(|(k, n)| k == &key_c && *n == expected_ord)));
            assert!(bud.is_some_and(|b| b.iter().any(|(k, n)| k == &key_d && *n == expected_ord)));
            assert!(!w.long_noted());
        }
    };

    check_parent_structures(&walk, 1, 2);

    // Pop in t, q, p order, verifying remaining bindings and parent structures after EACH drop.
    res_t.pop();
    check_resolver_bound(&res_t, b"t:x", None);
    check_resolver_bound(&res_q, b"q:x", Some(q_uri.as_bytes()));
    check_resolver_bound(&res_p, b"p:x", Some(p_uri.as_bytes()));
    check_parent_structures(&walk, 1, 2);

    res_q.pop();
    check_resolver_bound(&res_t, b"t:x", None);
    check_resolver_bound(&res_q, b"q:x", None);
    check_resolver_bound(&res_p, b"p:x", Some(p_uri.as_bytes()));
    check_parent_structures(&walk, 1, 2);

    res_p.pop();
    check_resolver_bound(&res_t, b"t:x", None);
    check_resolver_bound(&res_q, b"q:x", None);
    check_resolver_bound(&res_p, b"p:x", None);
    check_parent_structures(&walk, 1, 2);

    // Recreate t = a}z.
    let mut res_t2 = NamespaceResolver::default();
    res_t2.set_level(1);
    res_t2.add(PrefixDeclaration::Named(b"t"), Namespace(t_uri.as_bytes())).map_err(|e| format!("recreate t: {e}"))?;
    check_resolver_bound(&res_t2, b"t:x", Some(t_uri.as_bytes()));

    // Probe both keys bare (as open wrappers around BAD so we also check rendered paths and segments).
    walk.open(&plain_ev(None, &bare_c, false, false), PART, &mut acc);
    let seg_c = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
    walk.empty(&bad_numfmt_ev(&bad_val), PART, &mut acc);
    walk.close(PART, &mut acc);

    walk.open(&plain_ev(None, &bare_d, false, false), PART, &mut acc);
    let seg_d = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
    walk.empty(&bad_numfmt_ev(&bad_val), PART, &mut acc);
    walk.close(PART, &mut acc);

    check_parent_structures(&walk, 2, 4);
    walk.close(PART, &mut acc);

    let k4_deferred = acc.deferred_grammar_notes().len();
    let report = acc.finish();
    let numfmt: Vec<&str> = report.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect();
    assert_eq!(numfmt.len(), 2);

    if expect_long {
        // Exactly one K4 attempt and K1 ([?] suffix, clipped if > 4096).
        assert_eq!(k4_deferred, 1);
        assert!(report.coverage_notes.contains(&k4_text(PART)));
        let (sc_txt, sc_tl) = seg_c.ok_or_else(|| "missing seg_c".to_string())?;
        let (sd_txt, sd_tl) = seg_d.ok_or_else(|| "missing seg_d".to_string())?;
        assert_eq!(sc_tl, bare_c.len() + 3);
        assert_eq!(sd_tl, bare_d.len() + 3);
        if bare_c.len() + 3 <= 4096 {
            assert!(sc_txt.ends_with("[?]"));
            assert!(sd_txt.ends_with("[?]"));
            assert!(numfmt.iter().any(|m| m.contains(&format!("w:document/{bare_c}[?]/w:numFmt[1]"))));
            assert!(numfmt.iter().any(|m| m.contains(&format!("w:document/{bare_d}[?]/w:numFmt[1]"))));
        } else {
            assert_eq!(sc_txt.len(), 4096);
            assert_eq!(sd_txt.len(), 4096);
            assert!(numfmt.iter().all(|m| m.contains("w:document/...(truncated)")));
        }
    } else {
        assert_eq!(k4_deferred, 0);
        assert!(!report.coverage_notes.contains(&k4_text(PART)));
        assert_eq!(seg_c.as_ref().map(|(s, _)| s.as_str()), Some(format!("{key_c}[2]").as_str()));
        assert_eq!(seg_d.as_ref().map(|(s, _)| s.as_str()), Some(format!("{key_d}[2]").as_str()));
        assert!(numfmt.iter().any(|m| m.contains(&format!("w:document/{key_c}[2]/w:numFmt[1]"))));
        assert!(numfmt.iter().any(|m| m.contains(&format!("w:document/{key_d}[2]/w:numFmt[1]"))));
    }
    Ok(())
}

#[test]
fn direct_f2_synthetic_lifetime_replaces_e233() -> Result<(), String> {
    // Controlling replacement for E:233 (BRIEF.md §A): synthetic lifetime test with three
    // independently releasable resolver instances (short, LU 300B, and 64 KiB; bound-first & bare-first).
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);
    for bare_first in [false, true] {
        run_f2_synthetic_lifetime("a", bare_first, false)?;
        run_f2_synthetic_lifetime(&lu, bare_first, true)?;
        run_f2_synthetic_lifetime(&k64, bare_first, true)?;
    }

    // Labelled single-resolver pop control (reversed registration order: push p, q, t on
    // successive levels 1, 2, 3 and pop t, q, p).
    let mut single = NamespaceResolver::default();
    single.set_level(1);
    single.add(PrefixDeclaration::Named(b"p"), Namespace(b"a}b")).map_err(|e| e.to_string())?;
    single.set_level(2);
    single.add(PrefixDeclaration::Named(b"q"), Namespace(b"a")).map_err(|e| e.to_string())?;
    single.set_level(3);
    single.add(PrefixDeclaration::Named(b"t"), Namespace(b"a}z")).map_err(|e| e.to_string())?;
    single.pop();
    check_resolver_bound(&single, b"t:x", None);
    check_resolver_bound(&single, b"q:x", Some(b"a"));
    check_resolver_bound(&single, b"p:x", Some(b"a}b"));
    single.pop();
    check_resolver_bound(&single, b"q:x", None);
    check_resolver_bound(&single, b"p:x", Some(b"a}b"));
    single.pop();
    check_resolver_bound(&single, b"p:x", None);
    Ok(())
}

#[test]
fn direct_dup1_reader_poison_and_m2d_m2f() -> Result<(), String> {
    // Dup-1: duplicate xmlns:q driven on XmlReader alone poisons second binding to empty -> Unknown.
    let xml = r#"<r xmlns:q="urn:first" xmlns:q="urn:second"><q:x/></r>"#;
    let mut reader = XmlReader::new(xml);
    let mut buf = Vec::new();
    let (_, ev1) = reader.read_resolved_event_into(&mut buf).map_err(|e| e.to_string())?;
    assert!(matches!(ev1, Event::Start(_)));
    buf.clear();
    let (res2, ev2) = reader.read_resolved_event_into(&mut buf).map_err(|e| e.to_string())?;
    assert!(matches!(ev2, Event::Empty(_)));
    assert!(matches!(res2, ResolveResult::Unknown(_)), "duplicate xmlns:q must poison to Unknown");

    // M2-d: reads with no declarations across levels with text and comments restore bindings.
    let m2d = r#"<r xmlns:a="urn:a"><!--c-->text<m>mid<n>leaf</n></m><a:after/></r>"#;
    let mut r2 = XmlReader::new(m2d);
    let mut saw_after = false;
    loop {
        buf.clear();
        let (ns, ev) = r2.read_resolved_event_into(&mut buf).map_err(|e| e.to_string())?;
        match ev {
            Event::Empty(e) if e.local_name().as_ref() == b"after" => {
                assert!(matches!(ns, ResolveResult::Bound(u) if u.as_ref() == b"urn:a"));
                saw_after = true;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    assert!(saw_after);

    // M2-f: level-zero saturation (pop on level 0 leaves built-in seeds intact).
    let mut res0 = NamespaceResolver::default();
    res0.pop();
    let (xml_res, _) = resolve_element(&res0, QName(b"xml:item"));
    assert!(matches!(xml_res, ResolveResult::Bound(u) if u.as_ref() == b"http://www.w3.org/XML/1998/namespace"));
    Ok(())
}

#[test]
fn direct_uncertainty_promotion_at_1025_with_untracked_unresolved() {
    let mut walk = GrammarWalk::new(GrammarScope::Wml);
    let mut acc = Acc::default();
    walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc);

    // 1..1024 distinct untracked unresolved locals (>256 bytes each).
    for i in 0..1024u32 {
        let local = format!("{}{i:04}", "u".repeat(260));
        walk.empty(&plain_ev(None, &local, true, true), PART, &mut acc);
    }
    assert_eq!(walk.top_uncertain_state().map(|(p, l, _)| (p, l)), Some((false, 1024)));
    assert_eq!(walk.top_child_set_incomplete(), Some(true));
    assert_eq!(walk.top_budget_total(), Some(1024));
    assert_eq!(walk.top_budget_unknown(), Some(0));

    // Repeat before promotion does not grow or promote.
    let rep = format!("{}0000", "u".repeat(260));
    walk.empty(&plain_ev(None, &rep, true, true), PART, &mut acc);
    let cap_before = walk.top_uncertain_state().map_or(0, |(_, _, c)| c);
    assert_eq!(walk.top_uncertain_state().map(|(p, l, _)| (p, l)), Some((false, 1024)));

    // 1025th distinct unresolved local promotes, clears strings, retains vec capacity.
    let local_1025 = format!("{}1024", "u".repeat(260));
    walk.empty(&plain_ev(None, &local_1025, true, true), PART, &mut acc);
    assert_eq!(walk.top_uncertain_state(), Some((true, 0, cap_before)));
    assert!(cap_before >= 1024);

    // Later tracked admitted sibling gets lower-bound ordinal [>=1].
    walk.open(&plain_ev(None, "short", false, false), PART, &mut acc);
    assert_eq!(walk.top_segment().map(|(s, _, _)| s), Some("short[>=1]"));
    walk.close(PART, &mut acc);
}

#[test]
fn direct_o7_k4_attempt_and_queue_bounds() {
    let long_local = "x".repeat(300);
    // 145 + part.len() exact byte formula verified on ACTUAL production-queued strings in Acc
    // across part lengths 17, 4,096, and 65,535 (not only on the test's helper string).
    for part_len in [17usize, 4096, 65_535] {
        let part = "p".repeat(part_len);
        let mut walk = GrammarWalk::new(GrammarScope::Wml);
        let mut acc = Acc::default();
        walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), &part, &mut acc);
        walk.empty(&plain_ev(None, &long_local, false, false), &part, &mut acc);
        assert!(walk.long_noted());
        let queued = acc.deferred_grammar_notes();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].len(), 145 + part_len, "actual queued K4 byte length must equal 145 + part.len()");
        assert_eq!(queued[0], k4_text(&part));
        let rep = acc.finish();
        assert_eq!(rep.coverage_notes.len(), 1);
        assert_eq!(rep.coverage_notes[0].len(), 145 + part_len);
        assert_eq!(rep.coverage_notes[0], k4_text(&part));
    }

    // limits.notes == 0: nothing queued, nothing delivered, long_noted still flips once (no retry).
    let mut walk0 = GrammarWalk::new(GrammarScope::Wml);
    let mut acc0 = Acc::with_limits(Limits { notes: 0, ..Limits::default() });
    walk0.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc0);
    walk0.empty(&plain_ev(None, &long_local, false, false), PART, &mut acc0);
    assert!(walk0.long_noted());
    assert!(acc0.deferred_grammar_notes().is_empty());
    let rep0 = acc0.finish();
    assert!(rep0.coverage_notes.is_empty());
    assert_eq!(rep0.verdict, Verdict::Pass);

    // Deferred queue admission capped at limits.notes, spare room recomputed after base grammar notes.
    let mut acc = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
    acc.note_grammar("base_g1".to_string());
    for i in 0..4 {
        let mut w = GrammarWalk::new(GrammarScope::Wml);
        let p = format!("word/part{i}.xml");
        w.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), &p, &mut acc);
        w.empty(&plain_ev(None, &long_local, false, false), &p, &mut acc);
        // Second long element in same part must not attempt a second K4.
        w.empty(&plain_ev(None, &long_local, false, false), &p, &mut acc);
        assert!(w.long_noted());
    }
    // Deferred queue admitted at most limits.notes (2) entries in scan order.
    assert_eq!(acc.deferred_grammar_notes().len(), 2);
    assert_eq!(acc.deferred_grammar_notes()[0], k4_text("word/part0.xml"));
    assert_eq!(acc.deferred_grammar_notes()[1], k4_text("word/part1.xml"));
    // At finish: base_g1 takes slot 1, recomputed spare = 1, so only part0 K4 lands in slot 2.
    let rep = acc.finish();
    assert_eq!(rep.coverage_notes, vec!["base_g1".to_string(), k4_text("word/part0.xml")]);
    assert_eq!(rep.verdict, Verdict::Pass);

    // L-8: long root -> no K4.
    let mut w_root = GrammarWalk::new(GrammarScope::Wml);
    let mut acc_root = Acc::default();
    w_root.open(&plain_ev(None, &long_local, false, false), PART, &mut acc_root);
    assert!(!w_root.long_noted());
    assert!(acc_root.deferred_grammar_notes().is_empty());

    // L-10: long Unknown under unmodelled parent -> no K4.
    let mut w_unk = GrammarWalk::new(GrammarScope::Wml);
    let mut acc_unk = Acc::default();
    w_unk.open(&plain_ev(None, "unmodelledRoot", false, false), PART, &mut acc_unk);
    w_unk.empty(&plain_ev(None, &long_local, true, false), PART, &mut acc_unk);
    assert!(!w_unk.long_noted());
    assert!(acc_unk.deferred_grammar_notes().is_empty());
}

#[test]
fn direct_l1_255_256_257_and_caps_exact_structure_audit() {
    // Check 255, 256 (tracked) vs 257 (untracked) around budget (31/32/33) and ordinal (1023/1024/1025) caps,
    // including repeating BOTH the 1st local (0000 -> hit [2]) AND the 1,025th local (1024 -> refused [?]).
    for len in [255usize, 256, 257] {
        let mut walk = GrammarWalk::new(GrammarScope::Wml);
        let mut acc = Acc::default();
        walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc);
        for i in 0..1025u32 {
            let local = format!("{}{i:04}", "a".repeat(len - 4));
            assert_eq!(local.len(), len);
            walk.empty(&plain_ev(None, &local, false, false), PART, &mut acc);
        }
        // Repeat 1st local (0000) and 1,025th local (1024) as open/close to observe rendered segments too.
        let first = format!("{}0000", "a".repeat(len - 4));
        let n1025 = format!("{}1024", "a".repeat(len - 4));
        walk.open(&plain_ev(None, &first, false, false), PART, &mut acc);
        let seg_first = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
        walk.close(PART, &mut acc);

        walk.open(&plain_ev(None, &n1025, false, false), PART, &mut acc);
        let seg_1025 = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
        walk.close(PART, &mut acc);

        if len <= MAX_TRACKED_DISPLAY_LEN {
            assert_eq!(walk.top_ordinal_map().map(HashMap::len), Some(1024));
            assert_eq!(walk.top_unmodelled_path_names(), Some(1024));
            assert_eq!(walk.top_ordinal_map().and_then(|m| m.get(&first)), Some(&Some(2)));
            assert_eq!(walk.top_ordinal_map().and_then(|m| m.get(&n1025)), None, "1,025th local must remain refused on repeat");
            assert_eq!(seg_first, Some((format!("{first}[2]"), len + 3)));
            assert_eq!(seg_1025, Some((format!("{n1025}[?]"), len + 3)));
            assert_eq!(walk.top_budget_counts().map(<[_]>::len), Some(32));
            assert_eq!(walk.top_budget_unknown(), Some(32));
            assert_eq!(walk.top_budget_capped(), Some(true));
            assert_eq!(walk.top_budget_total(), Some(1027));
            assert!(!walk.long_noted());
        } else {
            assert_eq!(walk.top_ordinal_map().map(HashMap::len), Some(0));
            assert_eq!(walk.top_unmodelled_path_names(), Some(0));
            assert_eq!(seg_first, Some((format!("{first}[?]"), len + 3)));
            assert_eq!(seg_1025, Some((format!("{n1025}[?]"), len + 3)));
            assert_eq!(walk.top_budget_counts().map(<[_]>::len), Some(0));
            assert_eq!(walk.top_budget_unknown(), Some(0));
            assert_eq!(walk.top_budget_capped(), Some(false));
            assert_eq!(walk.top_budget_total(), Some(1027));
            assert!(walk.long_noted());
        }
    }
}

#[test]
fn direct_l1_twice_used_ascii_and_multibyte_hidden_state_grid() {
    // Complete twice-used ASCII & multibyte bare, recognised (w:), and Clark 255/256/257 hidden-state & exact-segment grid.
    let mb_exact = |target_bytes: usize| -> String {
        if target_bytes.is_multiple_of(2) { "é".repeat(target_bytes / 2) } else { format!("a{}", "é".repeat(target_bytes / 2)) }
    };
    for len in [255usize, 256, 257] {
        let cases: Vec<(&str, Option<Vec<u8>>, String, String)> = vec![
            ("bare_ascii", None, "b".repeat(len), "b".repeat(len)),
            ("bare_mb", None, mb_exact(len), mb_exact(len)),
            ("w_ascii", Some(NS_W.as_bytes().to_vec()), "r".repeat(len - 2), format!("w:{}", "r".repeat(len - 2))),
            ("w_mb", Some(NS_W.as_bytes().to_vec()), mb_exact(len - 2), format!("w:{}", mb_exact(len - 2))),
            ("clark_ascii", Some(vec![b'c'; len - 3]), "x".to_string(), format!("{{{}}}x", "c".repeat(len - 3))),
            ("clark_mb_uri", Some(mb_exact(len - 3).into_bytes()), "x".to_string(), format!("{{{}}}x", mb_exact(len - 3))),
            ("clark_mb_local", Some(b"u".to_vec()), mb_exact(len - 3), format!("{{u}}{}", mb_exact(len - 3))),
        ];
        for (kind, ns_opt, local, expected_display) in cases {
            assert_eq!(expected_display.len(), len, "bad test display length for {kind} {len}");
            let mut walk = GrammarWalk::new(GrammarScope::Wml);
            let mut acc = Acc::default();
            walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false, false), PART, &mut acc);

            walk.open(&plain_ev(ns_opt.as_deref(), &local, false, false), PART, &mut acc);
            let s1 = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
            walk.close(PART, &mut acc);

            walk.open(&plain_ev(ns_opt.as_deref(), &local, false, false), PART, &mut acc);
            let s2 = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
            walk.close(PART, &mut acc);

            assert_eq!(walk.top_budget_total(), Some(2), "{kind} {len}");
            if len <= MAX_TRACKED_DISPLAY_LEN {
                assert_eq!(s1, Some((format!("{expected_display}[1]"), len + 3)), "{kind} {len}");
                assert_eq!(s2, Some((format!("{expected_display}[2]"), len + 3)), "{kind} {len}");
                assert_eq!(walk.top_ordinal_map().and_then(|m| m.get(&expected_display)), Some(&Some(2)), "{kind} {len}");
                assert_eq!(walk.top_budget_counts(), Some([(expected_display.clone(), 2u32)].as_slice()), "{kind} {len}");
                assert!(!walk.long_noted(), "{kind} {len}");
            } else {
                assert_eq!(s1, Some((format!("{expected_display}[?]"), len + 3)), "{kind} {len}");
                assert_eq!(s2, Some((format!("{expected_display}[?]"), len + 3)), "{kind} {len}");
                assert_eq!(walk.top_ordinal_map().map(HashMap::len), Some(0), "{kind} {len}");
                assert_eq!(walk.top_budget_counts().map(<[_]>::len), Some(0), "{kind} {len}");
                assert!(walk.long_noted(), "{kind} {len}");
            }
        }
    }
}

fn part_a_xml() -> String {
    let long_ns = "u".repeat(300);
    let mut children = String::new();
    for i in 0..33 {
        children.push_str(&format!("<p:c{i}/>"));
    }
    format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}">{children}<w:body/></w:document>"#)
}

fn part_b_value_xml() -> String {
    let big_val = "v".repeat(8193);
    format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:numFmt w:val="{big_val}"/></w:body></w:document>"#)
}

fn part_l12_xml() -> String {
    let long_ns = "u".repeat(300);
    let big_val = "v".repeat(8193);
    let mut children = String::new();
    for i in 0..33 {
        children.push_str(&format!("<p:c{i}/>"));
    }
    format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}">{children}<x><w:numFmt w:val="{big_val}"/></x><w:body/></w:document>"#
    )
}

#[test]
fn direct_l11_new4_note_budget_matrix() {
    let xml_a = part_a_xml();
    let xml_b = part_b_value_xml();
    let is_val_b = |n: &str| n.starts_with("word/b.xml has a w:numFmt/@w:val attribute");

    // A, B at 0, 1, 2 spare slots.
    for spare in [0usize, 1, 2] {
        let mut acc = Acc::with_limits(Limits { notes: spare, ..Limits::default() });
        let _ = scan_part("word/a.xml", &xml_a, PartRole::Main, GrammarScope::Wml, &mut acc);
        let _ = scan_part("word/b.xml", &xml_b, PartRole::Main, GrammarScope::Wml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.verdict, Verdict::Pass);
        match spare {
            0 => assert!(rep.coverage_notes.is_empty()),
            1 => {
                assert_eq!(rep.coverage_notes.len(), 1);
                assert!(is_val_b(&rep.coverage_notes[0]), "{:?}", rep.coverage_notes);
            }
            2 => {
                assert_eq!(rep.coverage_notes.len(), 2);
                assert!(is_val_b(&rep.coverage_notes[0]));
                assert_eq!(rep.coverage_notes[1], k4_text("word/a.xml"));
            }
            _ => {}
        }
    }

    // A, A2, B at 0, 1, 2, 3 spare slots.
    for spare in [0usize, 1, 2, 3] {
        let mut acc = Acc::with_limits(Limits { notes: spare, ..Limits::default() });
        let _ = scan_part("word/a.xml", &xml_a, PartRole::Main, GrammarScope::Wml, &mut acc);
        let _ = scan_part("word/a2.xml", &xml_a, PartRole::Main, GrammarScope::Wml, &mut acc);
        let _ = scan_part("word/b.xml", &xml_b, PartRole::Main, GrammarScope::Wml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.verdict, Verdict::Pass);
        match spare {
            0 => assert!(rep.coverage_notes.is_empty()),
            1 => {
                assert_eq!(rep.coverage_notes.len(), 1);
                assert!(is_val_b(&rep.coverage_notes[0]));
            }
            2 => {
                assert_eq!(rep.coverage_notes.len(), 2);
                assert!(is_val_b(&rep.coverage_notes[0]));
                assert_eq!(rep.coverage_notes[1], k4_text("word/a.xml"));
            }
            3 => {
                assert_eq!(rep.coverage_notes.len(), 3);
                assert!(is_val_b(&rep.coverage_notes[0]));
                assert_eq!(rep.coverage_notes[1], k4_text("word/a.xml"));
                assert_eq!(rep.coverage_notes[2], k4_text("word/a2.xml"));
            }
            _ => {}
        }
    }

    // Grammar buffer already full (limits.notes entries), then A, B -> earlier notes only; K4 queued but gets no room.
    {
        let mut acc = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        acc.note_grammar("earlier1".to_string());
        acc.note_grammar("earlier2".to_string());
        let _ = scan_part("word/a.xml", &xml_a, PartRole::Main, GrammarScope::Wml, &mut acc);
        let _ = scan_part("word/b.xml", &xml_b, PartRole::Main, GrammarScope::Wml, &mut acc);
        assert_eq!(acc.deferred_grammar_notes(), &[k4_text("word/a.xml")]);
        let rep = acc.finish();
        assert_eq!(rep.coverage_notes, vec!["earlier1", "earlier2"]);
    }

    // Grammar buffer one short of full, then A, B -> earlier notes + value(B).
    {
        let mut acc = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        acc.note_grammar("earlier1".to_string());
        let _ = scan_part("word/a.xml", &xml_a, PartRole::Main, GrammarScope::Wml, &mut acc);
        let _ = scan_part("word/b.xml", &xml_b, PartRole::Main, GrammarScope::Wml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.coverage_notes.len(), 2);
        assert_eq!(rep.coverage_notes[0], "earlier1");
        assert!(is_val_b(&rep.coverage_notes[1]));
    }

    // A, then a part whose findings pass the per-rule cap (1 spare slot -> rule truncation note).
    {
        let xml_omission = format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body>{BAD}{BAD}</w:body></w:document>"#);
        let mut acc = Acc::with_limits(Limits { notes: 1, findings_per_rule: 1, ..Limits::default() });
        let _ = scan_part("word/a.xml", &xml_a, PartRole::Main, GrammarScope::Wml, &mut acc);
        let _ = scan_part("word/om.xml", &xml_omission, PartRole::Main, GrammarScope::Wml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.coverage_notes.len(), 1);
        assert!(rep.coverage_notes[0].contains("more than 1 GRAMMAR-NUMFMT-VALUE findings"), "{:?}", rep.coverage_notes);
    }
}

#[test]
fn direct_l12_new6_same_part_note_budget_matrix() {
    let xml = part_l12_xml();
    let is_val = |n: &str| n.starts_with("word/document.xml has a w:numFmt/@w:val attribute");

    // Run 1: small grammar buffer (limits.notes = 0, 1, 2).
    for spare in [0usize, 1, 2] {
        let mut acc = Acc::with_limits(Limits { notes: spare, ..Limits::default() });
        let _ = scan_part(PART, &xml, PartRole::Main, GrammarScope::Wml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.verdict, Verdict::Pass);
        match spare {
            0 => assert!(rep.coverage_notes.is_empty()),
            1 => {
                assert_eq!(rep.coverage_notes.len(), 1);
                assert!(is_val(&rep.coverage_notes[0]), "{:?}", rep.coverage_notes);
            }
            2 => {
                assert_eq!(rep.coverage_notes.len(), 2);
                assert!(is_val(&rep.coverage_notes[0]));
                assert_eq!(rep.coverage_notes[1], k4_text(PART));
            }
            _ => {}
        }
    }

    // Run 2: ordinary coverage notes using up other slots (limits.notes = 5; 5, 4, 3 ordinary notes -> 0, 1, 2 spare).
    for spare in [0usize, 1, 2] {
        let mut acc = Acc::with_limits(Limits { notes: 5, ..Limits::default() });
        let ord_count = 5 - spare;
        for i in 0..ord_count {
            acc.note(format!("ordinary_{i}"));
        }
        let _ = scan_part(PART, &xml, PartRole::Main, GrammarScope::Wml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.coverage_notes.len(), 5.min(ord_count + spare));
        for (i, note) in rep.coverage_notes.iter().enumerate().take(ord_count) {
            assert_eq!(*note, format!("ordinary_{i}"));
        }
        if spare >= 1 {
            assert!(is_val(&rep.coverage_notes[ord_count]));
        }
        if spare >= 2 {
            assert_eq!(rep.coverage_notes[ord_count + 1], k4_text(PART));
        }
    }

    // Same-part per-rule omission notice exposed at 1 spare slot.
    let long_ns = "u".repeat(300);
    let mut children = String::new();
    for i in 0..33 {
        children.push_str(&format!("<p:c{i}/>"));
    }
    let xml_om =
        format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}">{children}<w:body>{BAD}{BAD}</w:body></w:document>"#);
    let mut acc = Acc::with_limits(Limits { notes: 1, findings_per_rule: 1, ..Limits::default() });
    let _ = scan_part(PART, &xml_om, PartRole::Main, GrammarScope::Wml, &mut acc);
    let rep = acc.finish();
    assert_eq!(rep.coverage_notes.len(), 1);
    assert!(rep.coverage_notes[0].contains("more than 1 GRAMMAR-NUMFMT-VALUE findings"));
}

#[test]
fn direct_l9_new2_order_multiplicity_and_small_per_rule_caps() {
    let long_ns = "u".repeat(300);
    // L-9a: two equal long wrappers, first holds z/BAD, second holds a/BAD.
    let xml_9a = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}"><p:wrap><z>{BAD}</z></p:wrap><p:wrap><a>{BAD}</a></p:wrap><w:body/></w:document>"#
    );
    let mut acc = Acc::default();
    let _ = scan_part(PART, &xml_9a, PartRole::Main, GrammarScope::Wml, &mut acc);
    let rep = acc.finish();
    let msgs: Vec<&str> = rep.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect();
    assert_eq!(msgs.len(), 2);
    assert!(msgs[0].contains("/a[1]/w:numFmt[1]"), "{msgs:?}");
    assert!(msgs[1].contains("/z[1]/w:numFmt[1]"), "{msgs:?}");

    // L-9b: two equal long wrappers, each directly around BAD -> two IDENTICAL findings, both kept!
    let xml_9b = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}"><p:wrap>{BAD}</p:wrap><p:wrap>{BAD}</p:wrap><w:body/></w:document>"#
    );
    let mut acc_b = Acc::default();
    let _ = scan_part(PART, &xml_9b, PartRole::Main, GrammarScope::Wml, &mut acc_b);
    let rep_b = acc_b.finish();
    let msgs_b: Vec<&str> = rep_b.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect();
    assert_eq!(msgs_b.len(), 2);
    assert_eq!(msgs_b[0], msgs_b[1]);

    // L-9c: per-rule cap of 1 and 2 with later distinguishable warnings -> first emitted survive!
    let xml_9a_tail = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}"><p:wrap><z>{BAD}</z></p:wrap><p:wrap><a>{BAD}</a></p:wrap><later>{BAD}</later><w:body/></w:document>"#
    );
    for cap in [1usize, 2] {
        let mut a1 = Acc::with_limits(Limits { findings_per_rule: cap, ..Limits::default() });
        let _ = scan_part(PART, &xml_9a_tail, PartRole::Main, GrammarScope::Wml, &mut a1);
        let r1 = a1.finish();
        let m1: Vec<&str> = r1.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect();
        assert_eq!(m1.len(), cap);
        assert!(m1.iter().all(|m| !m.contains("later[1]")), "later finding must not displace earlier emitted ones");
        if cap == 1 {
            // Only the first emitted (z) survived admission before sort.
            assert!(m1[0].contains("/z[1]/"), "{m1:?}");
        } else {
            // Both z and a survived, then sorted alphabetically (a before z).
            assert!(m1[0].contains("/a[1]/") && m1[1].contains("/z[1]/"), "{m1:?}");
        }
    }

    let xml_9b_tail = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}"><p:wrap>{BAD}</p:wrap><p:wrap>{BAD}</p:wrap><later>{BAD}</later><w:body/></w:document>"#
    );
    for cap in [1usize, 2] {
        let mut a2 = Acc::with_limits(Limits { findings_per_rule: cap, ..Limits::default() });
        let _ = scan_part(PART, &xml_9b_tail, PartRole::Main, GrammarScope::Wml, &mut a2);
        let r2 = a2.finish();
        let m2: Vec<&str> = r2.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect();
        assert_eq!(m2.len(), cap);
        assert!(m2.iter().all(|m| !m.contains("later[1]")));
    }
}

fn build_minimal_clean_docx(doc_xml: &str) -> Result<Vec<u8>, String> {
    let ct = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
        "</Types>",
    );
    let pkg_rels = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
        "</Relationships>",
    );
    let doc_rels = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#,
    );
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, body) in [
            ("[Content_Types].xml", ct.as_bytes()),
            ("_rels/.rels", pkg_rels.as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
        ] {
            zw.start_file(name, opts).map_err(|e| e.to_string())?;
            zw.write_all(body).map_err(|e| e.to_string())?;
        }
        zw.finish().map_err(|e| e.to_string())?;
    }
    Ok(buf.into_inner())
}

#[test]
fn direct_exit_depth_and_exit_events_preserve_k4_and_suppress_close() -> Result<(), String> {
    let long_ns = "u".repeat(300);
    // Depth exit with open modelled frames and an already-queued K4 note.
    let xml_depth = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:p="{long_ns}"><p:long/><w:body><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:body></w:document>"#
    );
    let mut acc_d = Acc::with_limits(Limits { depth: 4, ..Limits::default() });
    let scan_d = scan_part(PART, &xml_depth, PartRole::Main, GrammarScope::Wml, &mut acc_d);
    assert!(!scan_d.syntax_complete);
    let rep_d = acc_d.finish();
    assert_eq!(rep_d.verdict, Verdict::Incomplete);
    assert!(rep_d.findings.iter().all(|f| f.rule != "GRAMMAR-REQUIRED-CHILD"), "open frames draw no close findings");
    assert!(rep_d.coverage_notes.contains(&k4_text(PART)), "already-queued K4 stays queued");

    // Event budget exit with open modelled frame and already-queued K4.
    let mut acc_e = Acc::with_limits(Limits { events: 5, ..Limits::default() });
    let scan_e = scan_part(PART, &xml_depth, PartRole::Main, GrammarScope::Wml, &mut acc_e);
    assert!(!scan_e.syntax_complete);
    let rep_e = acc_e.finish();
    assert_eq!(rep_e.verdict, Verdict::Incomplete);
    assert!(rep_e.findings.iter().all(|f| f.rule != "GRAMMAR-REQUIRED-CHILD"));
    assert!(rep_e.coverage_notes.contains(&k4_text(PART)));

    // Valid package tested through validate_bytes_limited with explicit depth and event limits.
    let pkg = build_minimal_clean_docx(&xml_depth)?;
    let pkg_depth = validate_bytes_limited(&pkg, Limits { depth: 4, ..Limits::default() });
    assert_eq!(pkg_depth.verdict, Verdict::Incomplete);
    assert!(pkg_depth.findings.iter().all(|f| f.rule != "GRAMMAR-REQUIRED-CHILD"));
    assert!(pkg_depth.coverage_notes.contains(&k4_text(PART)), "package depth exit must retain queued K4: {:?}", pkg_depth.coverage_notes);
    assert!(pkg_depth.coverage_notes.iter().any(|n| n.contains("nests deeper than 4 elements")));

    // Events budget = 5 in valid package: main part stops after <p:long/> and <w:body><w:tbl> with K4 queued.
    let pkg_events = validate_bytes_limited(&pkg, Limits { events: 5, ..Limits::default() });
    assert_eq!(pkg_events.verdict, Verdict::Incomplete);
    assert!(pkg_events.findings.iter().all(|f| f.rule != "GRAMMAR-REQUIRED-CHILD"));
    assert!(pkg_events.coverage_notes.contains(&k4_text(PART)), "package events exit must retain queued K4: {:?}", pkg_events.coverage_notes);
    assert!(pkg_events.coverage_notes.iter().any(|n| n.contains("more than 5 XML events")));
    Ok(())
}

#[test]
fn direct_reader_m2e1_m2e2_r3_and_f1a_hidden_state() -> Result<(), String> {
    let long_tag = "l".repeat(300);

    // M2-e1: partial adds before bad reserved binding (Erratum §2.8).
    // Prior Empty sibling <prev xmlns:prev="urn:p"/> exercises pending pop right before failing tag.
    let xml_m2e1 = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:anc="urn:anc"><prev xmlns:prev="urn:p"/><{long_tag} xmlns:ok1="urn:ok1" xmlns:ok2="urn:ok2" xmlns:xml="urn:wrong"/><w:body/></w:document>"#
    );
    {
        let mut r = XmlReader::new(&xml_m2e1);
        let mut buf = Vec::new();
        // Decl, Start(document), Empty(prev), then Err on failing tag.
        let _ = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        buf.clear();
        let _ = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        buf.clear();
        let _ = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        check_resolver_bound(r.resolver(), b"prev:x", Some(b"urn:p"));
        buf.clear();
        let err = r.read_event_into(&mut buf);
        assert!(matches!(err, Err(QuickXmlError::Namespace(NamespaceError::InvalidXmlPrefixBind(_)))), "expected reserved xml error, got {err:?}");
        // Pending pop ran (prev gone), earlier ancestor frame stands (anc intact), prior partial adds succeeded (ok1, ok2).
        check_resolver_bound(r.resolver(), b"prev:x", None);
        check_resolver_bound(r.resolver(), b"anc:x", Some(b"urn:anc"));
        check_resolver_bound(r.resolver(), b"ok1:x", Some(b"urn:ok1"));
        check_resolver_bound(r.resolver(), b"ok2:x", Some(b"urn:ok2"));
    }
    {
        let mut acc = Acc::default();
        let scan = scan_part(PART, &xml_m2e1, PartRole::Main, GrammarScope::Wml, &mut acc);
        assert!(scan.malformed.is_some(), "M2-e1 must stop as malformed");
        let rep = acc.finish();
        assert!(!rep.coverage_notes.contains(&k4_text(PART)), "M2-e1 failing tag must not dispatch to grammar");
        assert!(rep.findings.iter().all(|f| f.rule != "GRAMMAR-REQUIRED-CHILD"), "aborted scan draws no close findings");
    }

    // M2-e2: 257 declarations (256 prior adds succeed, 257th fails; pending pop ran; no grammar dispatch; clean teardown).
    let mut decls = String::new();
    for i in 0..257 {
        decls.push_str(&format!(r#" xmlns:d{i}="urn:d{i}""#));
    }
    let xml_m2e2 = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:anc="urn:anc"><prev xmlns:prev="urn:p"/><{long_tag}{decls}/><w:body/></w:document>"#
    );
    {
        let mut r = XmlReader::new(&xml_m2e2);
        let mut buf = Vec::new();
        let _ = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        buf.clear();
        let _ = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        buf.clear();
        let _ = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
        check_resolver_bound(r.resolver(), b"prev:x", Some(b"urn:p"));
        buf.clear();
        let err = r.read_event_into(&mut buf);
        assert!(
            matches!(err, Err(QuickXmlError::Namespace(NamespaceError::TooManyDeclarations(256)))),
            "expected TooManyDeclarations(256), got {err:?}"
        );
        // Pending pop removed prev, ancestor anc stands, all 256 prior declarations d0..d255 were added, d256 was NOT.
        check_resolver_bound(r.resolver(), b"prev:x", None);
        check_resolver_bound(r.resolver(), b"anc:x", Some(b"urn:anc"));
        check_resolver_bound(r.resolver(), b"d0:x", Some(b"urn:d0"));
        check_resolver_bound(r.resolver(), b"d255:x", Some(b"urn:d255"));
        check_resolver_bound(r.resolver(), b"d256:x", None);
    }
    {
        let mut acc = Acc::default();
        let scan = scan_part(PART, &xml_m2e2, PartRole::Main, GrammarScope::Wml, &mut acc);
        assert!(scan.malformed.is_none(), "M2-e2 is a budget stop, not malformed");
        assert!(!scan.syntax_complete);
        let rep = acc.finish();
        assert_eq!(rep.verdict, Verdict::Incomplete);
        assert!(rep.coverage_notes.iter().any(|n| n.contains("more than 256 namespace declarations")));
        assert!(!rep.coverage_notes.contains(&k4_text(PART)), "M2-e2 failing tag must not dispatch to grammar");
        assert!(rep.findings.iter().all(|f| f.rule != "GRAMMAR-REQUIRED-CHILD"));
    }

    Ok(())
}

#[test]
fn direct_r3_attlist_entries_and_f1a_hidden_state() -> Result<(), String> {
    // R3-a & R3-b: ATTLIST on Empty bare root with unused 64 KiB decl: 3 entries at S1 -> 2 at EOF in both modes;
    // only active scope gets DTD note, neither gets K4 (Erratum §2.8).
    let u64k = "u".repeat(65_536);
    let xml_r3 = format!(r#"<?xml version="1.0"?><!DOCTYPE r [<!ATTLIST r a CDATA "b">]><r xmlns:unused="{u64k}"/>"#);
    {
        let mut r = XmlReader::new(&xml_r3);
        let mut buf = Vec::new();
        let mut s1_entries = 0usize;
        let eof_entries = loop {
            buf.clear();
            let ev = r.read_event_into(&mut buf).map_err(|e| e.to_string())?;
            match ev {
                Event::Empty(_) => {
                    s1_entries = (0..=r.resolver().level()).map(|l| r.resolver().bindings_of(l).count()).sum();
                }
                Event::Eof => {
                    break (0..=r.resolver().level()).map(|l| r.resolver().bindings_of(l).count()).sum::<usize>();
                }
                _ => {}
            }
        };
        assert_eq!(s1_entries, 3, "R3 S1 must hold 2 seeds + 1 unused 64 KiB decl = 3 entries");
        assert_eq!(eof_entries, 2, "R3 EOF must hold 2 seeds only after pending pop");
    }
    for (scope, expect_dtd_note) in [(GrammarScope::Wml, true), (GrammarScope::None, false)] {
        let mut acc = Acc::default();
        let scan = scan_part(PART, &xml_r3, PartRole::Main, scope, &mut acc);
        assert!(scan.malformed.is_none() && scan.syntax_complete);
        let rep = acc.finish();
        assert_eq!(rep.coverage_notes.iter().filter(|n| n.contains("with ATTLIST")).count(), usize::from(expect_dtd_note));
        assert!(!rep.coverage_notes.contains(&k4_text(PART)));
    }

    // F1-a exact contiguous hidden state: immediate Empty <x xmlns:j="J" xmlns:k="B"/> then <x xmlns:="B">BAD</x>.
    let la = "a".repeat(300);
    let lb = "b".repeat(300);
    for (ns_a, ns_b, is_long) in [("A", "B", false), (la.as_str(), lb.as_str(), true)] {
        let xml_f1a = format!(
            r#"<w:document xmlns:w="{NS_W}" xmlns="{ns_a}"><x xmlns:j="J" xmlns:k="{ns_b}"/><x xmlns:="{ns_b}">{BAD}</x><w:body/></w:document>"#
        );
        let mut r = XmlReader::new(&xml_f1a);
        let mut walk = GrammarWalk::new(GrammarScope::Wml);
        let mut acc = Acc::default();
        let bad_val = GrammarAttrValue::Present("other-format".to_string());
        let mut buf = Vec::new();
        let mut saw_first_x = false;
        let mut seg_second_x = None;
        loop {
            buf.clear();
            let (ns_res, ev) = r.read_resolved_event_into(&mut buf).map_err(|e| e.to_string())?;
            let (ns_owned, ns_unk) = match ns_res {
                ResolveResult::Bound(ns) => (Some(ns.as_ref().to_vec()), false),
                ResolveResult::Unbound => (None, false),
                ResolveResult::Unknown(_) => (None, true),
            };
            match ev {
                Event::Start(e) => {
                    let loc = std::str::from_utf8(e.local_name().as_ref()).map_err(|err| err.to_string())?.to_string();
                    walk.open(&plain_ev(ns_owned.as_deref(), &loc, ns_unk, false), PART, &mut acc);
                    if loc == "x" {
                        seg_second_x = walk.top_segment().map(|(s, tl, _)| (s.to_string(), tl));
                    }
                }
                Event::Empty(e) => {
                    let loc = std::str::from_utf8(e.local_name().as_ref()).map_err(|err| err.to_string())?.to_string();
                    if loc == "numFmt" {
                        walk.empty(&bad_numfmt_ev(&bad_val), PART, &mut acc);
                    } else {
                        walk.empty(&plain_ev(ns_owned.as_deref(), &loc, ns_unk, false), PART, &mut acc);
                        if loc == "x" {
                            saw_first_x = true;
                            let key_a = format!("{{{ns_a}}}x");
                            if !is_long {
                                assert_eq!(walk.top_ordinal_map().and_then(|m| m.get(&key_a)), Some(&Some(1)));
                                assert_eq!(walk.top_budget_counts(), Some([(key_a, 1u32)].as_slice()));
                            } else {
                                assert_eq!(walk.top_ordinal_map().map(HashMap::len), Some(0));
                                assert_eq!(walk.top_budget_counts().map(<[_]>::len), Some(0));
                                assert_eq!(walk.top_budget_total(), Some(1));
                                assert!(walk.long_noted());
                            }
                        }
                    }
                }
                Event::End(_) => walk.close(PART, &mut acc),
                Event::Eof => break,
                _ => {}
            }
        }
        assert!(saw_first_x);
        let key_b = format!("{{{ns_b}}}x");
        if !is_long {
            assert_eq!(seg_second_x, Some((format!("{key_b}[1]"), key_b.len() + 3)));
        } else {
            assert_eq!(seg_second_x, Some((format!("{key_b}[?]"), key_b.len() + 3)));
        }
        let rep = acc.finish();
        let msgs: Vec<&str> = rep.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect();
        assert_eq!(msgs.len(), 1);
        let exp_ord = if is_long { "[?]" } else { "[1]" };
        assert!(msgs[0].contains(&format!("{key_b}{exp_ord}/w:numFmt[1]")));
    }
    Ok(())
}
