//! Package-level integration tests for the #10795 Opus B length cut (L = 256).
//!
//! Exercises the scan and package catalogue constructions from DESIGN.md §8 and
//! ERRATUM.md §§2, 5 at default package limits (direct walk/reader/small-budget
//! rows live in `src/length_cut_tests.rs`, and full base/R/candidate parity
//! verification runs in the O3 oracle harness).

use crate::common::{CT_CHART, CT_HEADER, Doc};
use wordcraft_validate::{Finding, Report, Verdict, validate_bytes};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const C_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const BAD: &str = r#"<w:numFmt w:val="other-format"/>"#;
const PART: &str = "word/document.xml";
const HDR_PART: &str = "word/header1.xml";

fn k4_note(part: &str) -> String {
    format!(
        "{part} has an unmodelled element name longer than 256 bytes; such names take no distinct-name slots and, below the root, show [?], not a sibling number"
    )
}

fn has_cap_note(report: &Report) -> bool {
    report.coverage_notes.iter().any(|n| n.contains("more than 32 distinct unmodelled child names"))
}

fn has_k4(report: &Report, part: &str) -> bool {
    let expected = k4_note(part);
    report.coverage_notes.iter().any(|n| n == &expected)
}

fn numfmt_msgs(report: &Report) -> Vec<&str> {
    report.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").map(|f| f.message.as_str()).collect()
}

fn rule_hits<'a>(report: &'a Report, rule: &str) -> Vec<&'a Finding> {
    report.findings.iter().filter(|f| f.rule == rule).collect()
}

fn wml_doc(xml: String) -> Report {
    let mut d = Doc::minimal();
    d.set(PART, xml);
    validate_bytes(&d.build())
}

fn header_doc(xml: String) -> Report {
    let mut d = Doc::minimal();
    d.add_with_override(HDR_PART, CT_HEADER, xml);
    validate_bytes(&d.build())
}

fn bare_fillers(n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("<f{i}/>"));
    }
    s
}

fn explicit_bare_fillers(n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!(r#"<f{i} xmlns=""/>"#));
    }
    s
}

fn long_fillers(n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("<lf:f{i}/>"));
    }
    s
}

#[test]
fn b1_rows_short_lu_and_64k() {
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);

    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        let p_uri = format!("{a_val}}}b");
        let disp = format!("{{{p_uri}}}c");

        // B1-a / N1: q:b}c, p:z, p:c, p:c
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}" xmlns:p="{p_uri}"><q:b}}c>{BAD}</q:b}}c><p:z>{BAD}</p:z><p:c>{BAD}</p:c><p:c>{BAD}</p:c><w:body/></w:document>"#
        ));
        assert_eq!(rep.verdict, Verdict::Pass);
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 4);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{disp}[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{p_uri}}}z[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{disp}[2]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{disp}[3]/w:numFmt[1]"))));
        } else if disp.len() + 3 < 4000 {
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{disp}[?]/w:numFmt[1]"))).count(), 3);
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{p_uri}}}z[?]/w:numFmt[1]"))).count(), 1);
        } else {
            assert!(msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
        }
    }
}

#[test]
fn b1_t_refused_and_held_1024_probe_streams() {
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);

    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        let p_uri = format!("{a_val}}}b");
        let disp = format!("{{{p_uri}}}c");

        // B1-T refused: f0..f1023, then 1,024-probe stream of q:b}c -> ordinal BOUND ([?]), cap note at f32, K4 only on long.
        let mut ref_probes = format!("<q:b}}c>{BAD}</q:b}}c>");
        for _ in 0..1022 {
            ref_probes.push_str("<q:b}c/>");
        }
        ref_probes.push_str(&format!("<q:b}}c>{BAD}</q:b}}c>"));
        let rep_ref = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}">{}{ref_probes}<w:body/></w:document>"#,
            bare_fillers(1024)
        ));
        assert!(has_cap_note(&rep_ref));
        assert_eq!(has_k4(&rep_ref, PART), is_long);
        let ref_msgs = numfmt_msgs(&rep_ref);
        assert_eq!(ref_msgs.len(), 2);
        if disp.len() + 3 < 4000 {
            assert_eq!(ref_msgs.iter().filter(|m| m.contains(&format!("{disp}[?]/w:numFmt[1]"))).count(), 2);
        } else {
            assert!(ref_msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
        }

        // B1-T held: q:b}c, then f0..f1023 (with BAD on f1023), then 1,024-probe stream of q:b}c.
        let mut held_fillers = bare_fillers(1023);
        held_fillers.push_str(&format!("<f1023>{BAD}</f1023>"));
        let mut held_probes = format!("<q:b}}c>{BAD}</q:b}}c>");
        for _ in 0..1022 {
            held_probes.push_str("<q:b}c/>");
        }
        held_probes.push_str(&format!("<q:b}}c>{BAD}</q:b}}c>"));
        let rep_held = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}"><q:b}}c/>{held_fillers}{held_probes}<w:body/></w:document>"#
        ));
        assert!(has_cap_note(&rep_held));
        assert_eq!(has_k4(&rep_held, PART), is_long);
        let hmsgs = numfmt_msgs(&rep_held);
        assert_eq!(hmsgs.len(), 3);
        if !is_long {
            assert!(hmsgs.iter().any(|m| m.contains("f1023[?]/w:numFmt[1]")));
            assert!(hmsgs.iter().any(|m| m.contains(&format!("{disp}[2]/w:numFmt[1]"))));
            assert!(hmsgs.iter().any(|m| m.contains(&format!("{disp}[1025]/w:numFmt[1]"))));
        } else {
            assert!(hmsgs.iter().any(|m| m.contains("f1023[1]/w:numFmt[1]")));
            if disp.len() + 3 < 4000 {
                assert_eq!(hmsgs.iter().filter(|m| m.contains(&format!("{disp}[?]/w:numFmt[1]"))).count(), 2);
            } else {
                assert_eq!(hmsgs.iter().filter(|m| m.contains("w:document/...(truncated)")).count(), 2);
            }
        }
    }
}

#[test]
fn b1_c_and_c5_braces_rows() {
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);

    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        let p_uri = format!("{a_val}}}b");
        let disp = format!("{{{p_uri}}}c");
        // Braces / C5: '}', '&#125;', '&#x7D;' give one group with the same length each way.
        for tok in ["}", "&#125;", "&#x7D;"] {
            let rep_c5 = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}" xmlns:p="{a_val}{tok}b"><q:b}}c>{BAD}</q:b}}c><p:c>{BAD}</p:c><w:body/></w:document>"#
            ));
            assert_eq!(has_k4(&rep_c5, PART), is_long);
            let c5_msgs = numfmt_msgs(&rep_c5);
            assert_eq!(c5_msgs.len(), 2);
            if !is_long {
                assert!(c5_msgs.iter().any(|m| m.contains(&format!("{disp}[1]/w:numFmt[1]"))));
                assert!(c5_msgs.iter().any(|m| m.contains(&format!("{disp}[2]/w:numFmt[1]"))));
            } else if disp.len() + 3 < 4000 {
                assert_eq!(c5_msgs.iter().filter(|m| m.contains(&format!("{disp}[?]/w:numFmt[1]"))).count(), 2);
            } else {
                assert!(c5_msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
            }
        }
    }

    // B1-c: U = 65,536 bytes; q:b}c, then 1,024 x Empty p:c; all 4 variants (both declaration orders x with/without p:z).
    let p64 = format!("{k64}}}b");
    let p_1024 = "<p:c/>".repeat(1024);
    for (decl_order, with_pz) in [
        (format!(r#"xmlns:q="{k64}" xmlns:p="{p64}""#), true),
        (format!(r#"xmlns:q="{k64}" xmlns:p="{p64}""#), false),
        (format!(r#"xmlns:p="{p64}" xmlns:q="{k64}""#), true),
        (format!(r#"xmlns:p="{p64}" xmlns:q="{k64}""#), false),
    ] {
        let pz = if with_pz { "<p:z/>" } else { "" };
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" {decl_order}><q:b}}c/>{pz}{p_1024}<p:c>{BAD}</p:c><w:body/></w:document>"#
        ));
        assert_eq!(rep.verdict, Verdict::Pass);
        assert!(has_k4(&rep, PART));
        assert!(!has_cap_note(&rep));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains("w:document/...(truncated)"));
    }
}

#[test]
fn n3_and_n6_rows() {
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);

    // N3: {a}b}c}d split three ways, all 6 permutations across short, LU, and 64 KiB.
    let perms = [
        ["<p1:b}c}d>", "<p2:c}d>", "<p3:d>"],
        ["<p1:b}c}d>", "<p3:d>", "<p2:c}d>"],
        ["<p2:c}d>", "<p1:b}c}d>", "<p3:d>"],
        ["<p2:c}d>", "<p3:d>", "<p1:b}c}d>"],
        ["<p3:d>", "<p1:b}c}d>", "<p2:c}d>"],
        ["<p3:d>", "<p2:c}d>", "<p1:b}c}d>"],
    ];
    let closes = |open: &str| open.replace('<', "</");
    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        for perm in perms {
            let mut body = String::new();
            for tag in perm {
                body.push_str(tag);
                body.push_str(BAD);
                body.push_str(&closes(tag));
            }
            let rep = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p1="{a_val}" xmlns:p2="{a_val}}}b" xmlns:p3="{a_val}}}b}}c">{body}<w:body/></w:document>"#
            ));
            assert_eq!(has_k4(&rep, PART), is_long);
            let msgs = numfmt_msgs(&rep);
            assert_eq!(msgs.len(), 3);
            if !is_long {
                for n in 1..=3 {
                    assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}b}}c}}d[{n}]/w:numFmt[1]"))));
                }
            } else if a_val.len() < 4000 {
                assert!(msgs.iter().all(|m| m.contains(&format!("{{{a_val}}}b}}c}}d[?]/w:numFmt[1]"))));
            } else {
                assert!(msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
            }
        }
    }

    // N6: p=a, q=a; p:x, q:x (short, LU, 64 KiB).
    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{a_val}" xmlns:q="{a_val}"><p:x>{BAD}</p:x><q:x>{BAD}</q:x><w:body/></w:document>"#
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}x[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}x[2]"))));
        } else if a_val.len() < 4000 {
            assert!(msgs.iter().all(|m| m.contains(&format!("{{{a_val}}}x[?]"))));
        } else {
            assert!(msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
        }
    }

    // N9: value used by an admitted name in one frame and a refused name (past 1,024 fillers) in another.
    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}"><frameA><q:x>{BAD}</q:x></frameA><frameB>{}<q:x>{BAD}</q:x></frameB><w:body/></w:document>"#,
            bare_fillers(1024)
        ));
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("frameA[1]/{{{a_val}}}x[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("frameB[1]/{{{a_val}}}x[?]/w:numFmt[1]"))));
        } else if a_val.len() < 4000 {
            assert!(msgs.iter().any(|m| m.contains(&format!("frameA[1]/{{{a_val}}}x[?]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("frameB[1]/{{{a_val}}}x[?]/w:numFmt[1]"))));
        } else {
            assert!(msgs.iter().all(|m| m.contains("...(truncated)")));
        }
    }
}

#[test]
fn n10p_n11_n12_rows() {
    let run = "n".repeat(200);
    let lu = "a".repeat(300);

    // N10+ short (207B) and LU (506B): 1024 siblings 0000..1023, repeat 1023, absent 9999.
    for (a_val, is_long) in [("a", false), (lu.as_str(), true)] {
        let mut s = String::new();
        for i in 0..1024u32 {
            s.push_str(&format!("<q:{run}{i:04}/>"));
        }
        s.push_str(&format!("<q:{run}1023>{BAD}</q:{run}1023>"));
        s.push_str(&format!("<q:{run}9999>{BAD}</q:{run}9999>"));
        let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}">{s}<w:body/></w:document>"#));
        assert_eq!(has_cap_note(&rep), !is_long);
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}{run}1023[2]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}{run}9999[?]/w:numFmt[1]"))));
        } else {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}{run}1023[?]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}{run}9999[?]/w:numFmt[1]"))));
        }
    }

    // N11: 1024 bare 65,536-byte locals containing '}' (65,531 + 1 + 4 = 65,536 bytes each, Erratum §2.6).
    {
        let pad = "k".repeat(65_531);
        let mut s = String::new();
        for i in 0..1024u32 {
            let local = format!("{pad}}}{i:04}");
            assert_eq!(local.len(), 65_536);
            s.push_str(&format!("<{local}/>"));
        }
        let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{s}<w:body/></w:document>"#));
        assert!(!has_cap_note(&rep));
        assert!(has_k4(&rep, PART));
    }

    // N12 taint with bound q:x (Erratum §2.7) + freed-slot K2 in a tainted part.
    for (a_val, is_long) in [("a", false), (lu.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY e "v">]><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}"><q:x>{BAD}</q:x><q:x>{BAD}</q:x><w:body/></w:document>"#
        ));
        assert!(rep.coverage_notes.iter().any(|n| n.contains("DTD present in")));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}x[>=1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}x[>=2]"))));
        } else {
            assert!(msgs.iter().all(|m| m.contains(&format!("{{{a_val}}}x[?]"))));
        }
    }
    // K2 in tainted part: 1024 distinct long fillers, then x twice -> x[>=1], x[>=2].
    {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY e "v">]><w:document xmlns:w="{W_NS}" xmlns:lf="{lu}">{}<x>{BAD}</x><x>{BAD}</x><w:body/></w:document>"#,
            long_fillers(1024)
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m.contains("/x[>=1]/w:numFmt[>=1]")));
        assert!(msgs.iter().any(|m| m.contains("/x[>=2]/w:numFmt[>=1]")));
        assert!(has_k4(&rep, PART));
    }

    // N12 raw local + N12 mc:AlternateContent + mc:ProcessContent (no K4 for suppressed child).
    {
        let rep_mc = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:p="{lu}" mc:Ignorable="p" mc:ProcessContent="p:ext"><p:ext/><w:body/></w:document>"#
        ));
        assert!(!has_k4(&rep_mc, PART), "suppressed mc:ProcessContent element must not emit K4");
        assert!(rep_mc.coverage_notes.iter().any(|n| n.contains("mc:ProcessContent")));
    }
}

#[test]
fn b2_m2_dup2_off_rows() {
    let la = "a".repeat(300);
    let lb = "b".repeat(300);

    // B2-a / N7, B2-b (B used first), B2-d (xmlns="A" xmlns:="B" both orders on one tag), B2-e, B2-f.
    for (ns_a, ns_b, is_long) in [("A", "B", false), (la.as_str(), lb.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{ns_a}"><x>{BAD}</x><x xmlns:="{ns_b}">{BAD}</x><x>{BAD}</x><w:body/></w:document>"#
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 3);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_a}}}x[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_b}}}x[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_a}}}x[2]/w:numFmt[1]"))));
        } else {
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{ns_a}}}x[?]/w:numFmt[1]"))).count(), 2);
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{ns_b}}}x[?]/w:numFmt[1]"))).count(), 1);
        }

        // B2-b: B used first, then A.
        let rep_b2b = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{ns_a}"><x xmlns:="{ns_b}">{BAD}</x><x>{BAD}</x><w:body/></w:document>"#
        ));
        let mb2b = numfmt_msgs(&rep_b2b);
        assert_eq!(mb2b.len(), 2);
        let ord = if is_long { "[?]" } else { "[1]" };
        assert!(mb2b.iter().any(|m| m.contains(&format!("{{{ns_b}}}x{ord}/w:numFmt[1]"))));
        assert!(mb2b.iter().any(|m| m.contains(&format!("{{{ns_a}}}x{ord}/w:numFmt[1]"))));

        // B2-d: xmlns="A" xmlns:="B" on one tag in both orders -> last written wins.
        let rep_d1 = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><x xmlns="{ns_a}" xmlns:="{ns_b}">{BAD}</x><w:body/></w:document>"#
        ));
        assert!(numfmt_msgs(&rep_d1)[0].contains(&format!("{{{ns_b}}}x{ord}/w:numFmt[1]")));
        let rep_d2 = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><x xmlns:="{ns_b}" xmlns="{ns_a}">{BAD}</x><w:body/></w:document>"#
        ));
        assert!(numfmt_msgs(&rep_d2)[0].contains(&format!("{{{ns_a}}}x{ord}/w:numFmt[1]")));

        // B2-f: xmlns="" and xmlns:="" inside A reset to bare x, then A restored.
        for reset_attr in [r#"xmlns="""#, r#"xmlns:="""#] {
            let rep_f = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{ns_a}"><x {reset_attr}>{BAD}</x><x>{BAD}</x><w:body/></w:document>"#
            ));
            let mf = numfmt_msgs(&rep_f);
            assert_eq!(mf.len(), 2);
            assert!(mf.iter().any(|m| m.contains("w:document/x[1]/w:numFmt[1]")));
            assert!(mf.iter().any(|m| m.contains(&format!("{{{ns_a}}}x{ord}/w:numFmt[1]"))));
        }
    }
}

#[test]
fn b2_c_e_g_fillers_and_reset_rows() {
    let la = "a".repeat(300);
    let lb = "b".repeat(300);

    // B2-e: <:x> with default in scope -> {?}x[?], x marked uncertain; LP -> not in budget (K3 when 33rd).
    let long_x = "x".repeat(300);
    for (loc, is_long) in [("x", false), (long_x.as_str(), true)] {
        let rep_e = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="A">{}<:{loc}>{BAD}</:{loc}><{loc} xmlns="">{BAD}</{loc}><w:body/></w:document>"#,
            explicit_bare_fillers(32)
        ));
        assert_eq!(has_cap_note(&rep_e), !is_long);
        assert_eq!(has_k4(&rep_e, PART), is_long);
        let me = numfmt_msgs(&rep_e);
        assert_eq!(me.len(), 2);
        assert!(me.iter().any(|m| m.contains(&format!("{{?}}{loc}[?]/w:numFmt[1]"))));
        let second_ord = if is_long { "[?]" } else { "[>=1]" };
        assert!(me.iter().any(|m| m.contains(&format!("/{loc}{second_ord}/w:numFmt[1]"))));
    }

    // B2-c (bare fillers <fN xmlns=""/>) vs B2-c inherited (<fN/>) at 30 / 31 / 33 (Erratum §2.2).
    for (n, cap_short, cap_long_bare, cap_long_inh) in [(30, false, false, false), (31, true, false, false), (33, true, true, false)] {
        let rep_short = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="A"><x/><x xmlns:="B"/>{}<w:body/></w:document>"#,
            explicit_bare_fillers(n)
        ));
        assert_eq!(has_cap_note(&rep_short), cap_short, "B2-c short n={n}");

        let rep_long_bare = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{la}"><x/><x xmlns:="{lb}"/>{}<w:body/></w:document>"#,
            explicit_bare_fillers(n)
        ));
        assert_eq!(has_cap_note(&rep_long_bare), cap_long_bare, "B2-c bare long n={n}");

        let rep_long_inh = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{la}"><x/><x xmlns:="{lb}"/>{}<w:body/></w:document>"#,
            bare_fillers(n)
        ));
        assert_eq!(has_cap_note(&rep_long_inh), cap_long_inh, "B2-c inherited long n={n}");
    }

    // B2-g readable reset: short, Q lengthened, local x lengthened (Erratum §2.3).
    for (q_uri, loc, expect_second_ord, expect_k4) in [("Q", "x", "[1]", false), (la.as_str(), "x", "[?]", true), ("Q", long_x.as_str(), "[?]", true)]
    {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{q_uri}"><q:{loc} xmlns:q="">{BAD}</q:{loc}><q:{loc}>{BAD}</q:{loc}><w:body/></w:document>"#
        ));
        assert!(!rule_hits(&rep, "XML-UNDECLARED-PREFIX").is_empty(), "undeclared q finding must stay");
        assert_eq!(has_k4(&rep, PART), expect_k4);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m.contains(&format!("{{?}}{loc}[?]/w:numFmt[1]"))));
        assert!(msgs.iter().any(|m| m.contains(&format!("{{{q_uri}}}{loc}{expect_second_ord}/w:numFmt[1]"))));
    }
}

#[test]
fn b2_h_dup2_m2_and_off_rows() {
    let la = "a".repeat(300);
    let lb = "b".repeat(300);
    let long_x = "x".repeat(300);

    // B2-h1 (true default poison &#0;) and B2-h2 (named-empty poison &#0;) (Erratum §2.3).
    for (loc, is_long) in [("x", false), (long_x.as_str(), true)] {
        let r1 = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{loc} xmlns="&#0;">{BAD}</{loc}><{loc}>{BAD}</{loc}><w:body/></w:document>"#
        ));
        assert!(!rule_hits(&r1, "XML-INVALID-CHAR").is_empty());
        assert_eq!(has_k4(&r1, PART), is_long);
        let m1 = numfmt_msgs(&r1);
        assert_eq!(m1.len(), 2);
        assert!(m1.iter().any(|m| m.contains(&format!("{{?}}{loc}[?]/w:numFmt[1]"))));
        if !is_long {
            assert!(m1.iter().any(|m| m.contains(&format!("/{loc}[>=1]/w:numFmt[1]"))));
        } else {
            assert!(m1.iter().any(|m| m.contains(&format!("/{loc}[?]/w:numFmt[1]"))));
        }

        let r2 = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{loc} xmlns:="&#0;">{BAD}</{loc}><w:body/></w:document>"#));
        assert!(!rule_hits(&r2, "XML-INVALID-CHAR").is_empty());
        assert_eq!(has_k4(&r2, PART), is_long);
        let m2 = numfmt_msgs(&r2);
        assert_eq!(m2.len(), 1);
        if !is_long {
            assert!(m2[0].contains(&format!("/{loc}[1]/w:numFmt[1]")));
        } else {
            assert!(m2[0].contains(&format!("/{loc}[?]/w:numFmt[1]")));
        }
    }

    // Dup-2: duplicate xmlns:q through scan stops as malformed before grammar sees element (no K4).
    let r_dup2 = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><q:x xmlns:q="{la}" xmlns:q="{lb}"/><w:body/></w:document>"#));
    assert!(!rule_hits(&r_dup2, "XML-MALFORMED").is_empty());
    assert!(!has_k4(&r_dup2, PART));

    // M2-a capped: both caps full, then 1,024 paired opens of xml:LP and xmlns:LP (341 & 334B whole segments, Erratum §2.4).
    let lp300 = "m".repeat(300);
    let mut m2a = bare_fillers(1024);
    for _ in 0..1024 {
        m2a.push_str(&format!("<xml:{lp300}></xml:{lp300}>"));
        m2a.push_str(&format!("<xmlns:{lp300}></xmlns:{lp300}>"));
    }
    m2a.push_str(&format!("<xml:{lp300}>{BAD}</xml:{lp300}><xmlns:{lp300}>{BAD}</xmlns:{lp300}>"));
    let r_m2a = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{m2a}<w:body/></w:document>"#));
    assert!(has_k4(&r_m2a, PART));
    let m2a_msgs = numfmt_msgs(&r_m2a);
    assert_eq!(m2a_msgs.len(), 2);
    assert!(m2a_msgs.iter().any(|m| m.contains(&format!("{{http://www.w3.org/XML/1998/namespace}}{lp300}[?]/w:numFmt[1]"))));
    assert!(m2a_msgs.iter().any(|m| m.contains(&format!("{{http://www.w3.org/2000/xmlns/}}{lp300}[?]/w:numFmt[1]"))));
}

#[test]
fn m2_uncapped_e2_and_off_rows() {
    let la = "a".repeat(300);
    let lp300 = "m".repeat(300);

    // M2-e2: 257 declarations on one element -> budget note + Incomplete, no grammar dispatch for this tag.
    let mut decls = String::new();
    for i in 0..257 {
        decls.push_str(&format!(r#" xmlns:d{i}="urn:d{i}""#));
    }
    let r_257 = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><x{decls}/><w:body/></w:document>"#));
    assert_eq!(r_257.verdict, Verdict::Incomplete);

    // M2-a uncapped, M2-b, M2-c, Off-inactive, Off-ATTLIST.
    for (loc, is_long) in [("item", false), (lp300.as_str(), true)] {
        let ord = if is_long { "[?]" } else { "[1]" };
        let r_m2a_u = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><xml:{loc}>{BAD}</xml:{loc}><xmlns:{loc}>{BAD}</xmlns:{loc}><w:body/></w:document>"#
        ));
        assert_eq!(has_k4(&r_m2a_u, PART), is_long);
        let mu = numfmt_msgs(&r_m2a_u);
        assert_eq!(mu.len(), 2);
        assert!(mu.iter().any(|m| m.contains(&format!("{{http://www.w3.org/XML/1998/namespace}}{loc}{ord}/w:numFmt[1]"))));
        assert!(mu.iter().any(|m| m.contains(&format!("{{http://www.w3.org/2000/xmlns/}}{loc}{ord}/w:numFmt[1]"))));

        // M2-c: default declared as XML URI; <item> and <xml:item> share one group [1], [2] (short) or [?], [?] (LP).
        let r_m2c = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="http://www.w3.org/XML/1998/namespace"><{loc}>{BAD}</{loc}><xml:{loc}>{BAD}</xml:{loc}><w:body/></w:document>"#
        ));
        assert_eq!(has_k4(&r_m2c, PART), is_long);
        let mc = numfmt_msgs(&r_m2c);
        assert_eq!(mc.len(), 2);
        if !is_long {
            assert!(mc.iter().any(|m| m.contains(&format!("{{http://www.w3.org/XML/1998/namespace}}{loc}[1]/w:numFmt[1]"))));
            assert!(mc.iter().any(|m| m.contains(&format!("{{http://www.w3.org/XML/1998/namespace}}{loc}[2]/w:numFmt[1]"))));
        } else {
            assert_eq!(mc.iter().filter(|m| m.contains(&format!("{{http://www.w3.org/XML/1998/namespace}}{loc}[?]/w:numFmt[1]"))).count(), 2);
        }
    }
    // M2-b: correct explicit xmlns:xml adds no binding and stays valid.
    let r_m2b = wml_doc(format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:xml="http://www.w3.org/XML/1998/namespace"><xml:item>{BAD}</xml:item><w:body/></w:document>"#
    ));
    assert!(numfmt_msgs(&r_m2b)[0].contains("{http://www.w3.org/XML/1998/namespace}item[1]/w:numFmt[1]"));

    // Off-inactive: inactive scope (customXml/item1.xml) with long names -> no grammar output, no K4.
    {
        let mut d = Doc::minimal();
        d.set("customXml/item1.xml", format!(r#"<?xml version="1.0"?><r xmlns:p="{la}"><p:x/></r>"#));
        let r_inact = validate_bytes(&d.build());
        assert!(!has_k4(&r_inact, "customXml/item1.xml"));
        assert!(r_inact.findings.iter().all(|f| !f.rule.starts_with("GRAMMAR-")));
    }

    // Off-ATTLIST: active scope with ATTLIST, long names -> DTD note only, no K4.
    let r_att = wml_doc(format!(
        r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ATTLIST w:document a CDATA "b">]><w:document xmlns:w="{W_NS}" xmlns:p="{la}"><p:x/><w:body/></w:document>"#
    ));
    assert!(r_att.coverage_notes.iter().any(|n| n.contains("with ATTLIST")));
    assert!(!has_k4(&r_att, PART));
}

#[test]
fn m1_c4_n16_collision_triples() {
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);

    // M1-a / N5: p=a; bare {a}b, p:b, both orders (short, LU, 64 KiB).
    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        for rev in [false, true] {
            let pair = if !rev {
                format!("<{{{a_val}}}b>{BAD}</{{{a_val}}}b><p:b>{BAD}</p:b>")
            } else {
                format!("<p:b>{BAD}</p:b><{{{a_val}}}b>{BAD}</{{{a_val}}}b>")
            };
            let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{a_val}">{pair}<w:body/></w:document>"#));
            assert_eq!(has_k4(&rep, PART), is_long);
            let msgs = numfmt_msgs(&rep);
            assert_eq!(msgs.len(), 2);
            if !is_long {
                assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}b[1]/w:numFmt[1]"))));
                assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}b[2]/w:numFmt[1]"))));
            } else if a_val.len() < 4000 {
                assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{a_val}}}b[?]/w:numFmt[1]"))).count(), 2);
            } else {
                assert!(msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
            }
        }
    }

    // M1-b / C3: f0..f1021, the pair, x, y, z -> y goes [?] -> [1] on long pair (K2).
    for (a_val, is_long) in [("a", false), (lu.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{a_val}">{}<{{{a_val}}}b/><p:b/><x>{BAD}</x><y>{BAD}</y><z>{BAD}</z><w:body/></w:document>"#,
            bare_fillers(1022)
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 3);
        assert!(msgs.iter().any(|m| m.contains("/x[1]/w:numFmt[1]")));
        assert!(msgs.iter().any(|m| m.contains("/z[?]/w:numFmt[1]")));
        let y_ord = if is_long { "/y[1]/w:numFmt[1]" } else { "/y[?]/w:numFmt[1]" };
        assert!(msgs.iter().any(|m| m.contains(y_ord)), "M1-b y mismatch: {msgs:?}");
    }
}

#[test]
fn m1_c_d_e_c4_and_n16_reversals() {
    let lp = "b".repeat(300);

    // M1-c / N4 triple + N16 (M1-c reversed), C4 literal pair, M1-d + N16 (M1-d reversed), M1-e, empty suffix <w:/>.
    for (x, is_long) in [("x", false), (lp.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="?"><u:{x}>{BAD}</u:{x}><{{?}}{x}>{BAD}</{{?}}{x}><q:{x}>{BAD}</q:{x}>{}<w:body/></w:document>"#,
            bare_fillers(31)
        ));
        assert!(!has_cap_note(&rep));
        assert!(!rule_hits(&rep, "XML-UNDECLARED-PREFIX").is_empty());
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 3);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{?}}{x}[?]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{?}}{x}[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{?}}{x}[2]/w:numFmt[1]"))));
        } else {
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{?}}{x}[?]/w:numFmt[1]"))).count(), 3);
        }

        // N16 (M1-c reversed): q:x, bare {?}x, u:x -> [1], [2], [?] (short) or [?], [?], [?] (LP).
        let rep_rev_c = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="?"><q:{x}>{BAD}</q:{x}><{{?}}{x}>{BAD}</{{?}}{x}><u:{x}>{BAD}</u:{x}>{}<w:body/></w:document>"#,
            bare_fillers(31)
        ));
        assert!(!has_cap_note(&rep_rev_c));
        assert!(!rule_hits(&rep_rev_c, "XML-UNDECLARED-PREFIX").is_empty());
        assert_eq!(has_k4(&rep_rev_c, PART), is_long);
        let mrc = numfmt_msgs(&rep_rev_c);
        assert_eq!(mrc.len(), 3);
        if !is_long {
            assert!(mrc.iter().any(|m| m.contains(&format!("{{?}}{x}[1]/w:numFmt[1]"))));
            assert!(mrc.iter().any(|m| m.contains(&format!("{{?}}{x}[2]/w:numFmt[1]"))));
            assert!(mrc.iter().any(|m| m.contains(&format!("{{?}}{x}[?]/w:numFmt[1]"))));
        } else {
            assert_eq!(mrc.iter().filter(|m| m.contains(&format!("{{?}}{x}[?]/w:numFmt[1]"))).count(), 3);
        }

        // C4 literal pair: Empty u:x, Empty q:x, then 31 fillers.
        let rep_c4 = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="?"><u:{x}/><q:{x}/>{}<w:body/></w:document>"#,
            bare_fillers(31)
        ));
        assert!(!has_cap_note(&rep_c4));
        assert!(!rule_hits(&rep_c4, "XML-UNDECLARED-PREFIX").is_empty());
        assert_eq!(has_k4(&rep_c4, PART), is_long);
    }
}

#[test]
fn m1_d_e_n16_and_empty_suffix() {
    let lp = "b".repeat(300);
    for (x, is_long) in [("x", false), (lp.as_str(), true)] {
        // M1-d: u:b}c, then p:c with p=?}b, 31 fillers (shared b lengthened in LP).
        let rep_m1d = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="?}}{x}"><u:{x}}}c>{BAD}</u:{x}}}c><p:c>{BAD}</p:c>{}<w:body/></w:document>"#,
            bare_fillers(31)
        ));
        assert!(!has_cap_note(&rep_m1d));
        let m1d = numfmt_msgs(&rep_m1d);
        assert_eq!(m1d.len(), 2);
        if !is_long {
            assert!(m1d.iter().any(|m| m.contains(&format!("{{?}}{x}}}c[?]/w:numFmt[1]"))));
            assert!(m1d.iter().any(|m| m.contains(&format!("{{?}}{x}}}c[1]/w:numFmt[1]"))));
        } else {
            assert_eq!(m1d.iter().filter(|m| m.contains(&format!("{{?}}{x}}}c[?]/w:numFmt[1]"))).count(), 2);
        }

        // N16 (M1-d reversed): p:c, then u:b}c, 31 fillers -> [1], [?] (short) or [?], [?] (LP).
        let rep_rev_d = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="?}}{x}"><p:c>{BAD}</p:c><u:{x}}}c>{BAD}</u:{x}}}c>{}<w:body/></w:document>"#,
            bare_fillers(31)
        ));
        assert!(!has_cap_note(&rep_rev_d));
        let mrd = numfmt_msgs(&rep_rev_d);
        assert_eq!(mrd.len(), 2);
        if !is_long {
            assert!(mrd.iter().any(|m| m.contains(&format!("{{?}}{x}}}c[1]/w:numFmt[1]"))));
            assert!(mrd.iter().any(|m| m.contains(&format!("{{?}}{x}}}c[?]/w:numFmt[1]"))));
        } else {
            assert_eq!(mrd.iter().filter(|m| m.contains(&format!("{{?}}{x}}}c[?]/w:numFmt[1]"))).count(), 2);
        }

        // M1-e: bare {a and bare {}b are distinct.
        let rep_m1e = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{{{x}>{BAD}</{{{x}><{{}}{x}>{BAD}</{{}}{x}><w:body/></w:document>"#
        ));
        let m1e = numfmt_msgs(&rep_m1e);
        assert_eq!(m1e.len(), 2);
        let ord = if is_long { "[?]" } else { "[1]" };
        assert!(m1e.iter().any(|m| m.contains(&format!("{{{x}{ord}/w:numFmt[1]"))));
        assert!(m1e.iter().any(|m| m.contains(&format!("{{}}{x}{ord}/w:numFmt[1]"))));
    }

    // Empty suffix <w:/> twice -> w:[1], w:[2] (not exempt).
    let rep_es = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:>{BAD}</w:><w:>{BAD}</w:><w:body/></w:document>"#));
    let mes = numfmt_msgs(&rep_es);
    assert_eq!(mes.len(), 2);
    assert!(mes.iter().any(|m| m.contains("w:document/w:[1]/w:numFmt[1]")));
    assert!(mes.iter().any(|m| m.contains("w:document/w:[2]/w:numFmt[1]")));
}

#[test]
fn f1_and_f2_including_eight_step_scan() {
    let la = "a".repeat(300);
    let lb = "b".repeat(300);
    let k64 = "a".repeat(65_536);

    // F1-a: contiguous no-pop j/k with IMMEDIATE Empty first child (D:477), plus F1-b (30/31 explicit bare fillers).
    for (ns_a, ns_b, is_long) in [("A", "B", false), (la.as_str(), lb.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{ns_a}"><x xmlns:j="J" xmlns:k="{ns_b}"/><x xmlns:="{ns_b}">{BAD}</x><w:body/></w:document>"#
        ));
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        let ord = if is_long { "[?]" } else { "[1]" };
        assert!(msgs[0].contains(&format!("{{{ns_b}}}x{ord}/w:numFmt[1]")));

        for (n, cap_short) in [(30usize, false), (31, true)] {
            let rep_b = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{ns_a}"><x xmlns:j="J" xmlns:k="{ns_b}"/><x xmlns:="{ns_b}"/>{}<w:body/></w:document>"#,
                explicit_bare_fillers(n)
            ));
            assert_eq!(has_cap_note(&rep_b), if is_long { false } else { cap_short });
        }
    }

    // F1-c hits (both with & without p:z, immediate j/k/l filler, 1,024 x p:c) and F1-c refused (full 1,024-probe refusal stream) at U = 65,536.
    {
        let p64 = format!("{k64}}}b");
        let jkl_filler = format!(r#"<f0 xmlns:j="{p64}" xmlns:k="{W_NS}" xmlns:l="{W_NS}"/>"#);
        let p_1024 = "<p:c/>".repeat(1024);
        for with_pz in [false, true] {
            let pz = if with_pz { "<p:z/>" } else { "" };
            let rep_hit = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{k64}" xmlns:p="{p64}">{jkl_filler}<q:b}}c/>{pz}{p_1024}<p:c>{BAD}</p:c><w:body/></w:document>"#
            ));
            assert_eq!(rep_hit.verdict, Verdict::Pass);
            assert!(has_k4(&rep_hit, PART));
            assert!(!has_cap_note(&rep_hit));
            assert!(numfmt_msgs(&rep_hit)[0].contains("w:document/...(truncated)"));
        }
        // F1-c refused: same root + immediate j/k/l first filler + f1..f1023 (1,024 bare fillers total) + 1,024 x q:b}c.
        let mut rest_fillers = String::new();
        for i in 1..1024 {
            rest_fillers.push_str(&format!("<f{i}/>"));
        }
        let mut ref_probes = format!("<q:b}}c>{BAD}</q:b}}c>");
        for _ in 0..1022 {
            ref_probes.push_str("<q:b}c/>");
        }
        ref_probes.push_str(&format!("<q:b}}c>{BAD}</q:b}}c>"));
        let rep_ref = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{k64}" xmlns:p="{p64}">{jkl_filler}{rest_fillers}{ref_probes}<w:body/></w:document>"#
        ));
        assert!(has_cap_note(&rep_ref));
        assert!(has_k4(&rep_ref, PART));
        assert_eq!(numfmt_msgs(&rep_ref).len(), 2);
    }
}

#[test]
fn f2_variants_prefix_unequal_temporary_and_1023() {
    let la = "a".repeat(300);

    // F2-a, F2 reversed, F2 bare-first, F2 prefix-unequal (both orders), F2 temporary, and F2 with 1,023 bare fillers.
    for (a_val, is_long) in [("a", false), (la.as_str(), true)] {
        let p_u = format!("{a_val}}}b");
        let t_u = format!("{a_val}}}z");
        // F2-a & F2 reversed.
        for rev in [false, true] {
            let pair = if !rev { format!("<p:c>{BAD}</p:c><q:b}}c>{BAD}</q:b}}c>") } else { format!("<q:b}}c>{BAD}</q:b}}c><p:c>{BAD}</p:c>") };
            let rep = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:t="{t_u}" xmlns:q="{a_val}" xmlns:p="{p_u}">{pair}<w:body/></w:document>"#
            ));
            let msgs = numfmt_msgs(&rep);
            assert_eq!(msgs.len(), 2);
            if !is_long {
                assert!(msgs.iter().any(|m| m.contains(&format!("{{{p_u}}}c[1]/w:numFmt[1]"))));
                assert!(msgs.iter().any(|m| m.contains(&format!("{{{p_u}}}c[2]/w:numFmt[1]"))));
            } else {
                assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{p_u}}}c[?]/w:numFmt[1]"))).count(), 2);
            }
        }
        // F2 bare-first: bare {a}z}v, then bare {a}b}c twice.
        let rep_bf = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{{{t_u}}}v>{BAD}</{{{t_u}}}v><{{{p_u}}}c>{BAD}</{{{p_u}}}c><{{{p_u}}}c>{BAD}</{{{p_u}}}c><w:body/></w:document>"#
        ));
        let mbf = numfmt_msgs(&rep_bf);
        assert_eq!(mbf.len(), 3);
        if !is_long {
            assert!(mbf.iter().any(|m| m.contains(&format!("{{{t_u}}}v[1]/w:numFmt[1]"))));
            assert!(mbf.iter().any(|m| m.contains(&format!("{{{p_u}}}c[1]/w:numFmt[1]"))));
            assert!(mbf.iter().any(|m| m.contains(&format!("{{{p_u}}}c[2]/w:numFmt[1]"))));
        } else {
            assert!(mbf.iter().any(|m| m.contains(&format!("{{{t_u}}}v[?]/w:numFmt[1]"))));
            assert_eq!(mbf.iter().filter(|m| m.contains(&format!("{{{p_u}}}c[?]/w:numFmt[1]"))).count(), 2);
        }
        // F2 prefix-unequal: r=a}bz, p=a}b; r:c, p:c in BOTH orders -> distinct [1], [1] (short) or [?], [?] (LU).
        let r_u = format!("{a_val}}}bz");
        for rev in [false, true] {
            let pair = if !rev { format!("<r:c>{BAD}</r:c><p:c>{BAD}</p:c>") } else { format!("<p:c>{BAD}</p:c><r:c>{BAD}</r:c>") };
            let rep_pu =
                wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{r_u}" xmlns:p="{p_u}">{pair}<w:body/></w:document>"#));
            let mpu = numfmt_msgs(&rep_pu);
            assert_eq!(mpu.len(), 2);
            let ord = if is_long { "[?]" } else { "[1]" };
            assert!(mpu.iter().any(|m| m.contains(&format!("{{{r_u}}}c{ord}/w:numFmt[1]"))));
            assert!(mpu.iter().any(|m| m.contains(&format!("{{{p_u}}}c{ord}/w:numFmt[1]"))));
        }
    }
}

#[test]
fn f2_temporary_and_1023_fillers() {
    let la = "a".repeat(300);
    for (a_val, is_long) in [("a", false), (la.as_str(), true)] {
        let p_u = format!("{a_val}}}b");
        // F2 temporary: v=a}b}zzz, q=a}b on one child, then {a}b}c, p:c, q:b}c -> [1], [2], [3] (short) or all [?] (LU).
        let rep_tmp = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}" xmlns:p="{p_u}"><tmp xmlns:v="{p_u}}}zzz" xmlns:q="{p_u}"/><{{{p_u}}}c>{BAD}</{{{p_u}}}c><p:c>{BAD}</p:c><q:b}}c>{BAD}</q:b}}c><w:body/></w:document>"#
        ));
        let mtmp = numfmt_msgs(&rep_tmp);
        assert_eq!(mtmp.len(), 3);
        if !is_long {
            for n in 1..=3 {
                assert!(mtmp.iter().any(|m| m.contains(&format!("{{{p_u}}}c[{n}]/w:numFmt[1]"))));
            }
        } else {
            assert_eq!(mtmp.iter().filter(|m| m.contains(&format!("{{{p_u}}}c[?]/w:numFmt[1]"))).count(), 3);
        }
        // F2 with 1,023 bare fillers between pair -> cap note shifts from f31 to f32 (NEW-3) (Erratum §2.5).
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}" xmlns:p="{p_u}"><p:c/>{}<q:b}}c>{BAD}</q:b}}c><w:body/></w:document>"#,
            bare_fillers(1023)
        ));
        assert!(has_cap_note(&rep));
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        if !is_long {
            assert!(msgs[0].contains(&format!("{{{p_u}}}c[2]/w:numFmt[1]")));
        } else {
            assert!(msgs[0].contains(&format!("{{{p_u}}}c[?]/w:numFmt[1]")));
        }
    }
}

#[test]
fn f2_eight_step_single_reader_scan() {
    let la = "a".repeat(300);
    let k64 = "a".repeat(65_536);

    // F2 eight-step real single-reader scan (Erratum §2.5 E:234-247, confirmed): bound-first and bare-first.
    for (a_val, is_long) in [("a", false), (la.as_str(), true), (k64.as_str(), true)] {
        let t_u = format!("{a_val}}}z");
        let p_u = format!("{a_val}}}b");
        for bare_first in [false, true] {
            let step2 = if bare_first { format!("<{{{p_u}}}c>{BAD}</{{{p_u}}}c>") } else { format!(r#"<q:b}}c xmlns:q="{a_val}">{BAD}</q:b}}c>"#) };
            let step3 = if bare_first { format!("<{{{p_u}}}d>{BAD}</{{{p_u}}}d>") } else { format!(r#"<p:d xmlns:p="{p_u}">{BAD}</p:d>"#) };
            let xml = format!(
                concat!(
                    r#"<?xml version="1.0"?><w:document xmlns:w="{w}">"#,
                    r#"<t:z xmlns:t="{t}">{bad}</t:z>"#,
                    "{s2}{s3}",
                    r#"<t:z xmlns:t="{t}">{bad}</t:z>"#,
                    r#"<p:c xmlns:p="{p}">{bad}</p:c>"#,
                    r#"<q:b}}d xmlns:q="{q}">{bad}</q:b}}d>"#,
                    "<{p_b}c>{bad}</{p_b}c>",
                    "<{p_b}d>{bad}</{p_b}d>",
                    "<w:body/></w:document>"
                ),
                w = W_NS,
                t = t_u,
                p = p_u,
                q = a_val,
                p_b = format!("{{{p_u}}}"),
                s2 = step2,
                s3 = step3,
                bad = BAD
            );
            let rep = wml_doc(xml);
            assert_eq!(rep.verdict, Verdict::Pass);
            assert_eq!(has_k4(&rep, PART), is_long);
            let msgs = numfmt_msgs(&rep);
            assert_eq!(msgs.len(), 8);
            if !is_long {
                assert!(msgs.iter().any(|m| m.contains(&format!("{{{t_u}}}z[1]/w:numFmt[1]"))));
                assert!(msgs.iter().any(|m| m.contains(&format!("{{{t_u}}}z[2]/w:numFmt[1]"))));
                for k in [format!("{{{p_u}}}c"), format!("{{{p_u}}}d")] {
                    for ord in [1, 2, 3] {
                        assert!(msgs.iter().any(|m| m.contains(&format!("{k}[{ord}]/w:numFmt[1]"))), "missing {k}[{ord}]");
                    }
                }
            } else if a_val.len() < 4000 {
                assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{t_u}}}z[?]/w:numFmt[1]"))).count(), 2);
                assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{p_u}}}c[?]/w:numFmt[1]"))).count(), 3);
                assert_eq!(msgs.iter().filter(|m| m.contains(&format!("{{{p_u}}}d[?]/w:numFmt[1]"))).count(), 3);
            } else {
                assert!(msgs.iter().all(|m| m.contains("w:document/...(truncated)")));
            }
        }
    }
}

#[test]
fn f3_r1_m3c_m4h_m5p_rows() {
    let lu = "a".repeat(300);
    let lp = "z".repeat(300);

    // F3-a fillers & probe, F3-b fillers & probe, F3-c, F3-d (1,100 invented W names).
    {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:lf="{lu}">{}<w:zz10795>{BAD}</w:zz10795><w:body/></w:document>"#,
            long_fillers(1024)
        ));
        assert!(!has_cap_note(&rep));
        assert!(has_k4(&rep, PART));
        assert!(numfmt_msgs(&rep).iter().any(|m| m.contains("w:zz10795[1]/w:numFmt[1]")));

        // F3-a probe: 1,024 bare fillers then long W name -> [?], cap note at f32, K4.
        let rep_p = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{}<w:{lp}>{BAD}</w:{lp}><w:body/></w:document>"#,
            bare_fillers(1024)
        ));
        assert!(has_cap_note(&rep_p));
        assert!(has_k4(&rep_p, PART));
        assert!(numfmt_msgs(&rep_p)[0].contains(&format!("w:{lp}[?]/w:numFmt[1]")));

        // F3-b fillers: 32 fillers then w:p -> [1], cap note on short fillers, none on LF.
        let r_f3b_f = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:lf="{lu}">{}<w:p>{BAD}</w:p><w:body/></w:document>"#,
            long_fillers(32)
        ));
        assert!(!has_cap_note(&r_f3b_f));
        assert!(numfmt_msgs(&r_f3b_f)[0].contains("w:p[1]/w:numFmt[1]"));

        // F3-b probe: 32 bare fillers then invented W name (short -> cap note; LP -> [?], no cap note).
        for (loc, is_long) in [("zz10795", false), (lp.as_str(), true)] {
            let r_f3b_p = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{}<w:{loc}>{BAD}</w:{loc}><w:body/></w:document>"#,
                bare_fillers(32)
            ));
            assert_eq!(has_cap_note(&r_f3b_p), !is_long);
            let ord = if is_long { "[?]" } else { "[1]" };
            assert!(numfmt_msgs(&r_f3b_p)[0].contains(&format!("w:{loc}{ord}/w:numFmt[1]")));
        }

        // F3-c: 32 fillers then w:body -> [1], no cap note.
        let r_f3c = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:lf="{lu}">{}<w:body>{BAD}</w:body></w:document>"#,
            long_fillers(32)
        ));
        assert!(!has_cap_note(&r_f3c));
        assert!(numfmt_msgs(&r_f3c)[0].contains("w:body[1]/w:numFmt[1]"));

        // F3-d: 1,100 invented W names (short: cap note, 1024 numbered + 76 [?]; LP: all [?], no cap note).
        for is_long in [false, true] {
            let pref = if is_long { "z".repeat(296) } else { "zz".to_string() };
            let mut s = String::new();
            for i in 0..1100u32 {
                if i == 0 || i == 1024 {
                    s.push_str(&format!("<w:{pref}{i:04}>{BAD}</w:{pref}{i:04}>"));
                } else {
                    s.push_str(&format!("<w:{pref}{i:04}/>"));
                }
            }
            let r_f3d = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{s}<w:body/></w:document>"#));
            assert_eq!(has_cap_note(&r_f3d), !is_long);
            assert_eq!(has_k4(&r_f3d, PART), is_long);
            let m = numfmt_msgs(&r_f3d);
            assert_eq!(m.len(), 2);
            if !is_long {
                assert!(m.iter().any(|x| x.contains("w:zz0000[1]/w:numFmt[1]")));
                assert!(m.iter().any(|x| x.contains("w:zz1024[?]/w:numFmt[1]")));
            } else {
                assert_eq!(m.iter().filter(|x| x.contains("[?]/w:numFmt[1]")).count(), 2);
            }
        }
    }
}

#[test]
fn r1_complete_grid() {
    let lu = "a".repeat(300);
    let lp = "z".repeat(300);

    // Complete R1 grid: w vs m both orders (short/LP), aliases (short/LP), 31 fillers (short/LF), 1023 fillers (short/LF).
    for (loc, is_long) in [("zz10795", false), (lp.as_str(), true)] {
        let ord = if is_long { "[?]" } else { "[1]" };
        for rev in [false, true] {
            let pair = if !rev {
                format!("<w:{loc}>{BAD}</w:{loc}><t:{loc}>{BAD}</t:{loc}>")
            } else {
                format!("<t:{loc}>{BAD}</t:{loc}><w:{loc}>{BAD}</w:{loc}>")
            };
            let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:t="{M_NS}">{pair}<w:body/></w:document>"#));
            let msgs = numfmt_msgs(&rep);
            assert_eq!(msgs.len(), 2);
            assert!(msgs.iter().any(|m| m.contains(&format!("w:{loc}{ord}/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("m:{loc}{ord}/w:numFmt[1]"))));
        }

        // R1 aliases: w1=W, w2=W -> one group [1], [2]; LP -> [?], [?].
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:w1="{W_NS}" xmlns:w2="{W_NS}"><w1:{loc}>{BAD}</w1:{loc}><w2:{loc}>{BAD}</w2:{loc}><w:body/></w:document>"#
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("w:{loc}[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("w:{loc}[2]"))));
        } else {
            assert!(msgs.iter().all(|m| m.contains(&format!("w:{loc}[?]"))));
        }
    }
    for (is_lf, fillers31, fillers1023) in [(false, bare_fillers(31), bare_fillers(1023)), (true, long_fillers(31), long_fillers(1023))] {
        // R1, 31 fillers: two names -> cap note on short only; two aliases -> no cap note either way.
        let r31_two = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:t="{M_NS}" xmlns:lf="{lu}">{fillers31}<w:zz10795/><t:zz10795/><w:body/></w:document>"#
        ));
        assert_eq!(has_cap_note(&r31_two), !is_lf);
        let r31_al = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:w1="{W_NS}" xmlns:w2="{W_NS}" xmlns:lf="{lu}">{fillers31}<w1:zz10795/><w2:zz10795/><w:body/></w:document>"#
        ));
        assert!(!has_cap_note(&r31_al));

        // R1, 1,023 fillers: two names -> m: [?] (short) vs [1] (LF); two aliases -> [1], [2] both ways.
        let r1023_two = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:t="{M_NS}" xmlns:lf="{lu}">{fillers1023}<w:zz10795>{BAD}</w:zz10795><t:zz10795>{BAD}</t:zz10795><w:body/></w:document>"#
        ));
        let m_two = numfmt_msgs(&r1023_two);
        assert!(m_two.iter().any(|m| m.contains("w:zz10795[1]/w:numFmt[1]")));
        let m_ord = if is_lf { "m:zz10795[1]/w:numFmt[1]" } else { "m:zz10795[?]/w:numFmt[1]" };
        assert!(m_two.iter().any(|m| m.contains(m_ord)));

        let r1023_al = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:w1="{W_NS}" xmlns:w2="{W_NS}" xmlns:lf="{lu}">{fillers1023}<w1:zz10795>{BAD}</w1:zz10795><w2:zz10795>{BAD}</w2:zz10795><w:body/></w:document>"#
        ));
        let m_al = numfmt_msgs(&r1023_al);
        assert!(m_al.iter().any(|m| m.contains("w:zz10795[1]/w:numFmt[1]")));
        assert!(m_al.iter().any(|m| m.contains("w:zz10795[2]/w:numFmt[1]")));
    }
}

#[test]
fn m3c_m3p_m4f_m1p_a2_a4_c2_m4h_m5p_rows() {
    let lu = "a".repeat(300);
    let lp = "z".repeat(300);
    let k64 = "a".repeat(65_536);

    // M3-c oversize middle + shorter sibling (O7 fault witness!).
    {
        let mid = format!("{}\u{1F980}", "m".repeat(4093));
        let rep = header_doc(format!(r#"<?xml version="1.0"?><r xmlns:w="{W_NS}"><{mid}>{BAD}</{mid}><s>{BAD}</s></r>"#));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m.contains(&format!("at r/...(truncated) in {HDR_PART}"))), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains(&format!("at r/s[1]/w:numFmt[1] in {HDR_PART}"))), "{msgs:?}");
        assert!(has_k4(&rep, HDR_PART));
    }

    // M3' (65,532B payload, 1,024 paired opens, caps full), M4-f / T4 (8,192 siblings in 128B ns, 4B locals),
    // M1' (1,024 5-byte locals on 65,536B URI), A2, A4 (ordinary/mix/bare/no-key), C1, C2 (without x), T3.
    {
        let u65532 = "u".repeat(65_532);
        let mut s_m3p = bare_fillers(1024);
        s_m3p.push_str(&"<q:item></q:item>".repeat(1024));
        let r_m3p = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{u65532}">{s_m3p}<w:body/></w:document>"#));
        assert!(has_cap_note(&r_m3p) && has_k4(&r_m3p, PART));

        // M4-f / T4: 8,192 Empty siblings each in its own 128B namespace, 4-byte locals (short 134B displays -> BOUND, no K4).
        let ns124 = "n".repeat(124);
        let mut s_m4f = String::with_capacity(8192 * 160);
        for i in 0..8192u32 {
            s_m4f.push_str(&format!(r#"<q:e{i:03} xmlns:q="{ns124}{i:04}"/>"#, i = i));
        }
        let r_m4f = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{s_m4f}<w:body/></w:document>"#));
        assert!(has_cap_note(&r_m4f) && !has_k4(&r_m4f, PART));

        // M1': 1,024 five-byte locals on one 65,536B value -> 0 key bytes, K3, K4.
        let mut s_m1p = String::new();
        for i in 0..1024u32 {
            s_m1p.push_str(&format!("<q:a{i:04}/>"));
        }
        let r_m1p = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{k64}">{s_m1p}<w:body/></w:document>"#));
        assert!(!has_cap_note(&r_m1p) && has_k4(&r_m1p, PART));

        // A2: A & B used first (long), then 1,500 siblings with distinct 10B values -> siblings 1023 & 1024 get [1] (K2).
        let mut s_a2 = "<a:x/><b:x/>".to_string();
        for i in 0..1500u32 {
            if i == 1022 || i == 1023 || i == 1024 {
                s_a2.push_str(&format!(r#"<s:e xmlns:s="urn:s{i:05}">{BAD}</s:e>"#));
            } else {
                s_a2.push_str(&format!(r#"<s:e xmlns:s="urn:s{i:05}"/>"#));
            }
        }
        let r_a2 =
            wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:a="{lu}" xmlns:b="{k64}">{s_a2}<w:body/></w:document>"#));
        assert!(has_cap_note(&r_a2) && has_k4(&r_a2, PART));
        let ma2 = numfmt_msgs(&r_a2);
        assert!(ma2.iter().any(|m| m.contains("{urn:s01022}e[1]/w:numFmt[1]")));
        assert!(ma2.iter().any(|m| m.contains("{urn:s01023}e[1]/w:numFmt[1]")));
        assert!(ma2.iter().any(|m| m.contains("{urn:s01024}e[?]/w:numFmt[1]")));

        // A4 ordinary, A4-mix, A4-bare, A4 no-key.
        let p_lu = format!("{lu}}}b");
        let a4_ord = format!("<p:c/>{}<p:c xmlns:p=\"{p_lu}\">{BAD}</p:c>", format!(r#"<p:c xmlns:p="{p_lu}"/>"#).repeat(1023));
        let r_a4o = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{p_lu}">{a4_ord}<w:body/></w:document>"#));
        assert!(has_k4(&r_a4o, PART) && numfmt_msgs(&r_a4o)[0].contains(&format!("{{{p_lu}}}c[?]/w:numFmt[1]")));

        let a4_mix = format!("<u:{lp}}}c/>{}<p:c xmlns:p=\"?}}{lp}\">{BAD}</p:c>", format!(r#"<p:c xmlns:p="?}}{lp}"/>"#).repeat(1023));
        let r_a4m = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{a4_mix}<w:body/></w:document>"#));
        assert!(has_k4(&r_a4m, PART) && !rule_hits(&r_a4m, "XML-UNDECLARED-PREFIX").is_empty());

        let a4_bare = format!("<{{?}}{lp}}}c/>{}<p:c xmlns:p=\"?}}{lp}\">{BAD}</p:c>", format!(r#"<p:c xmlns:p="?}}{lp}"/>"#).repeat(1023));
        let r_a4b = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{a4_bare}<w:body/></w:document>"#));
        assert!(has_k4(&r_a4b, PART) && rule_hits(&r_a4b, "XML-UNDECLARED-PREFIX").is_empty());

        let r_a4nk = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{p_lu}">{}{a4_ord}<w:body/></w:document>"#,
            bare_fillers(1024)
        ));
        assert!(has_cap_note(&r_a4nk) && has_k4(&r_a4nk, PART));

        // C2 (without x): pair + f0..f30 -> 32 names, no cap note in short, LU, or 64 KiB.
        for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
            let r_c2 = wml_doc(format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{a_val}}}b" xmlns:q="{a_val}"><p:c/><q:b}}c/>{}<w:body/></w:document>"#,
                bare_fillers(31)
            ));
            assert!(!has_cap_note(&r_c2));
            assert_eq!(has_k4(&r_c2, PART), is_long);
        }
    }
}

#[test]
fn m4h_and_m5p_rows() {
    let lu = "a".repeat(300);

    // M5': f0..f1022, 1024 paired q:item, then y, z.
    {
        let mut s = bare_fillers(1023);
        for _ in 0..1024 {
            s.push_str("<q:item></q:item>");
        }
        s.push_str(&format!("<y>{BAD}</y><z>{BAD}</z>"));
        let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{lu}">{s}<w:body/></w:document>"#));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m.contains("/y[1]/w:numFmt[1]")), "K2 visible through y");
        assert!(msgs.iter().any(|m| m.contains("/z[?]/w:numFmt[1]")));
    }

    // M4-h (T1 & T2) with brace and brace-free 8,192B controls (Erratum §2.6).
    for sep in ['}', 'b'] {
        let uri = format!("urn:a{sep}{}", "x".repeat(8186));
        assert_eq!(uri.len(), 8192);
        let mut t1 = String::new();
        for i in 0..128 {
            t1.push_str(&format!("<q:item{i:04}/>"));
        }
        let r1 = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{uri}">{t1}<w:body/></w:document>"#));
        assert!(!has_cap_note(&r1));
        assert!(has_k4(&r1, PART));

        let mut t2 = String::new();
        for _ in 0..16 {
            t2.push_str("<q:item>");
        }
        for _ in 0..16 {
            t2.push_str("</q:item>");
        }
        let r2 = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{uri}">{t2}<w:body/></w:document>"#));
        assert!(!has_cap_note(&r2));
        assert!(has_k4(&r2, PART));
    }
}

#[test]
fn c6_complete_42_x_3_matrix() {
    let lu = "a".repeat(300);
    let k64 = "a".repeat(65_536);
    let tokens = ["}", "&#125;", "&#x7D;"];
    let counts = [0usize, 30, 31, 32, 1022, 1023, 1024];

    for (a_val, is_long) in [("a", false), (lu.as_str(), true), (k64.as_str(), true)] {
        for tok in tokens {
            for reversed in [false, true] {
                let (first, second) =
                    if !reversed { ("<p:c/>", format!("<q:b}}c>{BAD}</q:b}}c>")) } else { ("<q:b}c/>", format!("<p:c>{BAD}</p:c>")) };
                for &n in &counts {
                    let xml = format!(
                        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{a_val}{tok}b" xmlns:q="{a_val}">{first}{second}{}<x>{BAD}</x><w:body/></w:document>"#,
                        bare_fillers(n)
                    );
                    let rep = wml_doc(xml);
                    assert_eq!(rep.verdict, Verdict::Pass);
                    assert_eq!(has_k4(&rep, PART), is_long);

                    let expected_cap = if !is_long { n >= 31 } else { n >= 32 };
                    assert_eq!(has_cap_note(&rep), expected_cap, "C6 cap mismatch is_long={is_long} tok={tok} rev={reversed} n={n}");

                    let msgs = numfmt_msgs(&rep);
                    assert_eq!(msgs.len(), 2);
                    let expected_x = match (is_long, n) {
                        (false, 0..=1022) => "x[1]",
                        (false, 1023 | 1024) => "x[?]",
                        (true, 0..=1023) => "x[1]",
                        (true, 1024) => "x[?]",
                        _ => "x[?]",
                    };
                    assert!(
                        msgs.iter().any(|m| m.contains(&format!("w:document/{expected_x}/w:numFmt[1]"))),
                        "C6 x ordinal mismatch is_long={is_long} n={n}: {msgs:?}"
                    );
                    if !is_long {
                        assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}b}}c[2]/w:numFmt[1]"))));
                    } else if a_val.len() < 4000 {
                        assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}b}}c[?]/w:numFmt[1]"))));
                    } else {
                        assert!(msgs.iter().any(|m| m.contains("w:document/...(truncated)")));
                    }
                }
            }
        }
    }
}

#[test]
fn l_rows_cut_boundaries_uncertainty_total_and_new1_new5() {
    // L-1: complete twice-used ASCII & multibyte grid for bare, recognised (w:), and Clark at 255/256/257 bytes,
    // asserting EXACT [1]/[2] vs [?]/[?] ordinals in findings (not only K4 presence).
    let mb_exact = |target_bytes: usize| -> String {
        if target_bytes.is_multiple_of(2) { "é".repeat(target_bytes / 2) } else { format!("a{}", "é".repeat(target_bytes / 2)) }
    };
    let assert_pair_ordinals = |rep: &Report, disp: &str, len: usize, label: &str| {
        assert_eq!(has_k4(rep, PART), len > 256, "K4 mismatch for {label} len={len}");
        let msgs = numfmt_msgs(rep);
        assert_eq!(msgs.len(), 2, "finding count for {label} len={len}");
        if len <= 256 {
            assert!(msgs.iter().any(|m| m.contains(&format!("/{disp}[1]/w:numFmt[1]"))), "{label} {len}: {msgs:?}");
            assert!(msgs.iter().any(|m| m.contains(&format!("/{disp}[2]/w:numFmt[1]"))), "{label} {len}: {msgs:?}");
        } else {
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("/{disp}[?]/w:numFmt[1]"))).count(), 2, "{label} {len}: {msgs:?}");
        }
    };

    for len in [255usize, 256, 257] {
        // Bare ASCII & Bare multibyte
        let bare = "b".repeat(len);
        let r = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{bare}>{BAD}</{bare}><{bare}>{BAD}</{bare}><w:body/></w:document>"#
        ));
        assert_pair_ordinals(&r, &bare, len, "bare_ascii");

        let mb = mb_exact(len);
        assert_eq!(mb.len(), len);
        let r_mb =
            wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{mb}>{BAD}</{mb}><{mb}>{BAD}</{mb}><w:body/></w:document>"#));
        assert_pair_ordinals(&r_mb, &mb, len, "bare_mb");

        // Recognised w: ASCII & multibyte (display = "w:" + local => local = len - 2).
        let wloc = "r".repeat(len - 2);
        let r_w = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:{wloc}>{BAD}</w:{wloc}><w:{wloc}>{BAD}</w:{wloc}><w:body/></w:document>"#
        ));
        assert_pair_ordinals(&r_w, &format!("w:{wloc}"), len, "w_ascii");

        let wloc_mb = mb_exact(len - 2);
        let r_w_mb = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:{wloc_mb}>{BAD}</w:{wloc_mb}><w:{wloc_mb}>{BAD}</w:{wloc_mb}><w:body/></w:document>"#
        ));
        assert_pair_ordinals(&r_w_mb, &format!("w:{wloc_mb}"), len, "w_mb");

        // Clark ASCII, Clark multibyte URI, Clark multibyte local.
        let curi = "c".repeat(len - 3);
        let r_c = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:c="{curi}"><c:x>{BAD}</c:x><c:x>{BAD}</c:x><w:body/></w:document>"#
        ));
        assert_pair_ordinals(&r_c, &format!("{{{curi}}}x"), len, "clark_ascii");

        let curi_mb = mb_exact(len - 3);
        let r_c_mb_uri = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:c="{curi_mb}"><c:x>{BAD}</c:x><c:x>{BAD}</c:x><w:body/></w:document>"#
        ));
        assert_pair_ordinals(&r_c_mb_uri, &format!("{{{curi_mb}}}x"), len, "clark_mb_uri");

        let cloc_mb = mb_exact(len - 3);
        let r_c_mb_loc = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:c="u"><c:{cloc_mb}>{BAD}</c:{cloc_mb}><c:{cloc_mb}>{BAD}</c:{cloc_mb}><w:body/></w:document>"#
        ));
        assert_pair_ordinals(&r_c_mb_loc, &format!("{{u}}{cloc_mb}"), len, "clark_mb_local");

        // L-1 Unknown: undeclared u: of 255/256/257 bytes after 32 bare fillers -> cap note at 255/256, none at 257.
        let uloc = "u".repeat(len - 3);
        let r_u = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{}<u:{uloc}>{BAD}</u:{uloc}><w:body/></w:document>"#,
            bare_fillers(32)
        ));
        assert_eq!(has_cap_note(&r_u), len <= 256);
        assert_eq!(has_k4(&r_u, PART), len > 256);
        assert!(numfmt_msgs(&r_u)[0].contains(&format!("{{?}}{uloc}[?]/w:numFmt[1]")));
    }
}

#[test]
fn l5_l5b_l6_l7_l8_uncertainty_total_and_new1_new5() {
    // L-5: chart scope c:chartSpace/c:extLst/c:ext with one long-named child -> NO GRAMMAR-REQUIRED-CHILD (total advanced!).
    {
        let long_ns = "u".repeat(300);
        let mut d = Doc::minimal();
        d.add_with_override(
            "word/charts/chart1.xml",
            CT_CHART,
            format!(
                r#"<?xml version="1.0"?><c:chartSpace xmlns:c="{C_NS}" xmlns:p="{long_ns}"><c:chart><c:plotArea><c:barChart><c:barDir val="col"/><c:grouping val="clustered"/><c:axId val="1"/><c:axId val="2"/></c:barChart></c:plotArea></c:chart><c:extLst><c:ext uri="{{0}}"><p:item/></c:ext></c:extLst></c:chartSpace>"#
            ),
        );
        let rep = validate_bytes(&d.build());
        assert!(
            !rep.findings.iter().any(|f| f.rule == "GRAMMAR-REQUIRED-CHILD" && f.message.contains("c:ext")),
            "L-5: total must advance for untracked child in c:ext: {:?}",
            rep.findings
        );
        assert!(has_k4(&rep, "word/charts/chart1.xml"));
    }

    // L-5b: chart scope c:chartSpace whose only child is <:LONG/> (local 254B -> display 257B, unresolved) -> NO missing c:chart!
    {
        let loc254 = "l".repeat(254);
        let mut d = Doc::minimal();
        d.add_with_override(
            "word/charts/chart1.xml",
            CT_CHART,
            format!(r#"<?xml version="1.0"?><c:chartSpace xmlns:c="{C_NS}"><:{loc254}/></c:chartSpace>"#),
        );
        let rep = validate_bytes(&d.build());
        assert!(
            !rep.findings.iter().any(|f| f.rule == "GRAMMAR-REQUIRED-CHILD" && f.message.contains("c:chart")),
            "L-5b: child_set_incomplete must be set on untracked unresolved child: {:?}",
            rep.findings
        );
        assert!(has_k4(&rep, "word/charts/chart1.xml"));
    }

    // L-6: <:LONG/> (local 254B, unresolved) then bare <LONG> around BAD -> LONG[>=1]; undeclared prefix control -> LONG[1].
    {
        let loc254 = "l".repeat(254);
        let r_unres =
            wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><:{loc254}/><{loc254}>{BAD}</{loc254}><w:body/></w:document>"#));
        let msgs = numfmt_msgs(&r_unres);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains(&format!("/{loc254}[>=1]/w:numFmt[1]")), "L-6 failed: {msgs:?}");

        let r_ctrl =
            wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><u:{loc254}/><{loc254}>{BAD}</{loc254}><w:body/></w:document>"#));
        let ctrl_msgs = numfmt_msgs(&r_ctrl);
        assert_eq!(ctrl_msgs.len(), 1);
        assert!(ctrl_msgs[0].contains(&format!("/{loc254}[1]/w:numFmt[1]")), "L-6 control failed: {ctrl_msgs:?}");
    }

    // L-7a & L-7b (NEW-1 both directions):
    // L-7a forward: 4068B Clark display, 1000 occurrences, last around BAD -> base 4097 (cut), B 4094 (whole!).
    {
        let uri4065 = "u".repeat(4065);
        let mut s = "<p:x/>".repeat(999);
        s.push_str(&format!("<p:x>{BAD}</p:x>"));
        let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{uri4065}">{s}<w:body/></w:document>"#));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        let expected_path = format!("w:document/{{{uri4065}}}x[?]/w:numFmt[1]");
        assert_eq!(expected_path.len(), 4094);
        assert!(msgs[0].contains(&format!("at {expected_path} in {PART}")));
    }

    // L-7b reverse: 4079B bare root, 1024 distinct long children, then x ten times (tenth around BAD) -> B 4097 (cut!).
    {
        let root4079 = "r".repeat(4079);
        let lu = "u".repeat(300);
        let mut s = long_fillers(1024);
        s.push_str(&"<x/>".repeat(9));
        s.push_str(&format!("<x>{BAD}</x>"));
        let rep = header_doc(format!(r#"<?xml version="1.0"?><{root4079} xmlns:w="{W_NS}" xmlns:lf="{lu}">{s}</{root4079}>"#));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains("...(truncated)"), "L-7b reverse must truncate at 4097 bytes: {msgs:?}");
    }

    // L-7c (NEW-5 channel 1: undeliverable w:val, forward & reverse, exact text + repeated-trigger once-only check) (Erratum §5.1).
    let val8193 = "v".repeat(8193);
    {
        // Forward: 4068B wrapper, occurrence 1000 -> base 4097 cut, B 4094 whole; second trigger must not duplicate note.
        let uri4065 = "u".repeat(4065);
        let mut s = "<p:x/>".repeat(999);
        s.push_str(&format!(r#"<p:x><w:numFmt w:val="{val8193}"/><w:numFmt w:val="{val8193}"/></p:x>"#));
        let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{uri4065}">{s}<w:body/></w:document>"#));
        let expected_path = format!("w:document/{{{uri4065}}}x[?]/w:numFmt[1]");
        assert_eq!(expected_path.len(), 4094);
        let expected_note =
            format!("{PART} has a w:numFmt/@w:val attribute at {expected_path} whose value could not be delivered; format value was not checked");
        let nf_notes: Vec<&String> = rep.coverage_notes.iter().filter(|n| n.contains("w:numFmt/@w:val attribute")).collect();
        assert_eq!(nf_notes, vec![&expected_note], "L-7c forward exact text & once-only mismatch: {:?}", rep.coverage_notes);
    }
    {
        // Reverse: 4079B bare root, 1024 long children, tenth x -> base 4096 whole, B 4097 cut; exact truncated text & once-only check.
        let root4079 = "r".repeat(4079);
        let lu = "u".repeat(300);
        let mut s = long_fillers(1024);
        s.push_str(&"<x/>".repeat(9));
        s.push_str(&format!(r#"<x><w:numFmt w:val="{val8193}"/><w:numFmt w:val="{val8193}"/></x>"#));
        let rep = header_doc(format!(r#"<?xml version="1.0"?><{root4079} xmlns:w="{W_NS}" xmlns:lf="{lu}">{s}</{root4079}>"#));
        let expected_rev_path = format!("{root4079}/x/...(truncated)");
        assert_eq!(expected_rev_path.len(), 4096);
        let expected_rev_note = format!(
            "{HDR_PART} has a w:numFmt/@w:val attribute at {expected_rev_path} whose value could not be delivered; format value was not checked"
        );
        let nf_notes: Vec<&String> = rep.coverage_notes.iter().filter(|n| n.contains("w:numFmt/@w:val attribute")).collect();
        assert_eq!(nf_notes, vec![&expected_rev_note], "L-7c reverse exact text & once-only mismatch: {:?}", rep.coverage_notes);
    }

    // L-7d (NEW-5 channel 2: unresolved val prefix via entity declaration, forward & reverse, exact text + repeated trigger) (Erratum §5.1).
    {
        // Forward: 4066B wrapper, occurrence 1000, DTD entity ns -> base 4099 cut, B 4094 whole; second trigger must not duplicate note.
        let uri4063 = "u".repeat(4063);
        let mut s = "<p:x/>".repeat(999);
        s.push_str(r#"<p:x><w:numFmt xmlns:u="&ns;" u:val="bad"/><w:numFmt xmlns:u="&ns;" u:val="bad"/></p:x>"#);
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY ns "urn:foreign">]><w:document xmlns:w="{W_NS}" xmlns:p="{uri4063}">{s}<w:body/></w:document>"#
        ));
        let dtd_idx = rep.coverage_notes.iter().position(|n| n.contains("DTD present in"));
        let expected_path = format!("w:document/{{{uri4063}}}x[?]/w:numFmt[>=1]");
        assert_eq!(expected_path.len(), 4094);
        let expected_note = format!(
            "{PART} has a val attribute with an unresolved namespace prefix on w:numFmt at {expected_path}; whether it is w:val could not be established, so format value was not checked"
        );
        let attr_notes: Vec<&String> =
            rep.coverage_notes.iter().filter(|n| n.contains("val attribute with an unresolved namespace prefix on w:numFmt")).collect();
        assert_eq!(attr_notes, vec![&expected_note], "L-7d forward exact text & once-only mismatch: {:?}", rep.coverage_notes);
        let attr_idx = rep.coverage_notes.iter().position(|n| n == &expected_note);
        assert!(dtd_idx.is_some() && attr_idx.is_some() && dtd_idx < attr_idx);
    }
    {
        // Reverse: 4077B bare root, 1024 long children, tenth x, DTD entity ns -> base 4096 whole, B 4099 cut; exact truncated text & once-only check.
        let root4077 = "r".repeat(4077);
        let lu = "u".repeat(300);
        let mut s = long_fillers(1024);
        s.push_str(&"<x/>".repeat(9));
        s.push_str(r#"<x><w:numFmt xmlns:u="&ns;" u:val="bad"/><w:numFmt xmlns:u="&ns;" u:val="bad"/></x>"#);
        let rep = header_doc(format!(
            r#"<?xml version="1.0"?><!DOCTYPE {root4077} [<!ENTITY ns "urn:foreign">]><{root4077} xmlns:w="{W_NS}" xmlns:lf="{lu}">{s}</{root4077}>"#
        ));
        let dtd_idx = rep.coverage_notes.iter().position(|n| n.contains("DTD present in"));
        let expected_rev_path = format!("{root4077}/x[>/...(truncated)");
        assert_eq!(expected_rev_path.len(), 4096);
        let expected_rev_note = format!(
            "{HDR_PART} has a val attribute with an unresolved namespace prefix on w:numFmt at {expected_rev_path}; whether it is w:val could not be established, so format value was not checked"
        );
        let attr_notes: Vec<&String> =
            rep.coverage_notes.iter().filter(|n| n.contains("val attribute with an unresolved namespace prefix on w:numFmt")).collect();
        assert_eq!(attr_notes, vec![&expected_rev_note], "L-7d reverse exact text & once-only mismatch: {:?}", rep.coverage_notes);
        let attr_idx = rep.coverage_notes.iter().position(|n| n == &expected_rev_note);
        assert!(dtd_idx.is_some() && attr_idx.is_some() && dtd_idx < attr_idx);
    }

    // L-8: long root element around BAD -> clipped path, no ordinal, no K4.
    {
        let root5000 = "r".repeat(5000);
        let rep = header_doc(format!(r#"<?xml version="1.0"?><{root5000} xmlns:w="{W_NS}">{BAD}</{root5000}>"#));
        assert!(!has_k4(&rep, HDR_PART));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains(&format!("at {}/...(truncated) in {HDR_PART}", "r".repeat(4081))));
    }
}
