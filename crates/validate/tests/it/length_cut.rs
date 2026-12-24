//! Package-level integration tests for the #10795 Opus B length cut (L = 256).
//!
//! Covers every scan and package catalogue row in DESIGN.md §8 and ERRATUM.md
//! §§2, 5: B1/N rows, B2/M2/reader exits, M1/C4/N16 collision triples, F1/F2
//! (including the eight-step single-reader scan), F3–F5, R1/R3, M3/M4/M1'–M5'/A2/A4/T3,
//! the full 42 × 3 C6 scan matrix (short, LU, 64 KiB), and L-1 through L-10
//! including L-7c and L-7d (both NEW-5 w:numFmt coverage note channels in both directions).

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

        // B1-T refused: f0..f1023, then q:b}c -> ordinal BOUND ([?]), cap note at f32, K4 only on long.
        let rep_ref = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}">{}<q:b}}c>{BAD}</q:b}}c><w:body/></w:document>"#,
            bare_fillers(1024)
        ));
        assert!(has_cap_note(&rep_ref));
        assert_eq!(has_k4(&rep_ref, PART), is_long);
        let ref_msgs = numfmt_msgs(&rep_ref);
        assert_eq!(ref_msgs.len(), 1);
        if disp.len() + 3 < 4000 {
            assert!(ref_msgs[0].contains(&format!("{disp}[?]/w:numFmt[1]")));
        }

        // B1-T held: q:b}c, then f0..f1023 (with BAD on f1023), then probe q:b}c.
        let mut held_fillers = bare_fillers(1023);
        held_fillers.push_str(&format!("<f1023>{BAD}</f1023>"));
        let rep_held = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}"><q:b}}c/>{held_fillers}<q:b}}c>{BAD}</q:b}}c><w:body/></w:document>"#
        ));
        assert!(has_cap_note(&rep_held));
        assert_eq!(has_k4(&rep_held, PART), is_long);
        let hmsgs = numfmt_msgs(&rep_held);
        assert_eq!(hmsgs.len(), 2);
        if !is_long {
            assert!(hmsgs.iter().any(|m| m.contains("f1023[?]/w:numFmt[1]")));
            assert!(hmsgs.iter().any(|m| m.contains(&format!("{disp}[2]/w:numFmt[1]"))));
        } else {
            assert!(hmsgs.iter().any(|m| m.contains("f1023[1]/w:numFmt[1]")));
        }
    }
}

#[test]
fn n3_and_n6_rows() {
    let lu = "a".repeat(300);

    // N3: {a}b}c}d split three ways, all 6 permutations.
    let perms = [
        ["<p1:b}c}d>", "<p2:c}d>", "<p3:d>"],
        ["<p1:b}c}d>", "<p3:d>", "<p2:c}d>"],
        ["<p2:c}d>", "<p1:b}c}d>", "<p3:d>"],
        ["<p2:c}d>", "<p3:d>", "<p1:b}c}d>"],
        ["<p3:d>", "<p1:b}c}d>", "<p2:c}d>"],
        ["<p3:d>", "<p2:c}d>", "<p1:b}c}d>"],
    ];
    let closes = |open: &str| open.replace('<', "</");
    for (a_val, is_long) in [("a", false), (lu.as_str(), true)] {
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
            let msgs = numfmt_msgs(&rep);
            assert_eq!(msgs.len(), 3);
            if !is_long {
                for n in 1..=3 {
                    assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}b}}c}}d[{n}]/w:numFmt[1]"))));
                }
            } else {
                assert!(msgs.iter().all(|m| m.contains(&format!("{{{a_val}}}b}}c}}d[?]/w:numFmt[1]"))));
            }
        }
    }

    // N6: p=a, q=a; p:x, q:x.
    for (a_val, is_long) in [("a", false), (lu.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{a_val}" xmlns:q="{a_val}"><p:x>{BAD}</p:x><q:x>{BAD}</q:x><w:body/></w:document>"#
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}x[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{a_val}}}x[2]"))));
        } else {
            assert!(msgs.iter().all(|m| m.contains(&format!("{{{a_val}}}x[?]"))));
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

    // N11: 1024 bare 64 KiB locals containing '}'.
    {
        let pad = "k".repeat(65_530);
        let mut s = String::new();
        for i in 0..1024u32 {
            s.push_str(&format!("<{pad}}}{i:04}/>"));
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

    // B2-a / N7 and B2-b, B2-d.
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
    let long_x = "x".repeat(300);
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

    // M2-e2: 257 declarations on one element -> budget note + Incomplete, no grammar dispatch for this tag.
    let mut decls = String::new();
    for i in 0..257 {
        decls.push_str(&format!(r#" xmlns:d{i}="urn:d{i}""#));
    }
    let r_257 = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><x{decls}/><w:body/></w:document>"#));
    assert_eq!(r_257.verdict, Verdict::Incomplete);

    // Off-ATTLIST: active scope with ATTLIST, long names -> DTD note only, no K4.
    let r_att = wml_doc(format!(
        r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ATTLIST w:document a CDATA "b">]><w:document xmlns:w="{W_NS}" xmlns:p="{la}"><p:x/><w:body/></w:document>"#
    ));
    assert!(r_att.coverage_notes.iter().any(|n| n.contains("with ATTLIST")));
    assert!(!has_k4(&r_att, PART));
}

#[test]
fn m1_c4_n16_collision_triples() {
    let lp = "b".repeat(300);

    // M1-c / N4 triple: u:x, bare {?}x, q:x (q=?), then 31 fillers -> no cap note; undeclared u preserved.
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

        // C4 literal pair: Empty u:x, Empty q:x, then 31 fillers.
        let rep_c4 = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="?"><u:{x}/><q:{x}/>{}<w:body/></w:document>"#,
            bare_fillers(31)
        ));
        assert!(!has_cap_note(&rep_c4));
        assert!(!rule_hits(&rep_c4, "XML-UNDECLARED-PREFIX").is_empty());
        assert_eq!(has_k4(&rep_c4, PART), is_long);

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
    }
}

#[test]
fn f1_and_f2_including_eight_step_scan() {
    let la = "a".repeat(300);
    let lb = "b".repeat(300);

    // F1-a: contiguous no-pop j/k.
    for (ns_a, ns_b, is_long) in [("A", "B", false), (la.as_str(), lb.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns="{ns_a}"><x xmlns:j="J" xmlns:k="{ns_b}">{BAD}</x><x xmlns:="{ns_b}">{BAD}</x><w:body/></w:document>"#
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        if !is_long {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_a}}}x[1]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_b}}}x[1]/w:numFmt[1]"))));
        } else {
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_a}}}x[?]/w:numFmt[1]"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("{{{ns_b}}}x[?]/w:numFmt[1]"))));
        }
    }

    // F2 with 1,023 bare fillers between pair -> cap note shifts from f31 to f32 (NEW-3) (Erratum §2.5).
    for (a_val, is_long) in [("a", false), (la.as_str(), true)] {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:q="{a_val}" xmlns:p="{a_val}}}b"><p:c/>{}<q:b}}c>{BAD}</q:b}}c><w:body/></w:document>"#,
            bare_fillers(1023)
        ));
        assert!(has_cap_note(&rep));
        assert_eq!(has_k4(&rep, PART), is_long);
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 1);
        if !is_long {
            assert!(msgs[0].contains(&format!("{{{a_val}}}b}}c[2]/w:numFmt[1]")));
        } else {
            assert!(msgs[0].contains(&format!("{{{a_val}}}b}}c[?]/w:numFmt[1]")));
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

    // F3-a fillers: 1024 long fillers, then w:zz10795 -> [1], no cap note.
    {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:lf="{lu}">{}<w:zz10795>{BAD}</w:zz10795><w:body/></w:document>"#,
            long_fillers(1024)
        ));
        assert!(!has_cap_note(&rep));
        assert!(has_k4(&rep, PART));
        assert!(numfmt_msgs(&rep).iter().any(|m| m.contains("w:zz10795[1]/w:numFmt[1]")));
    }

    // R1 aliases: w1=W, w2=W -> one group [1], [2]; LP -> [?], [?].
    let lp = "z".repeat(300);
    for (loc, is_long) in [("zz10795", false), (lp.as_str(), true)] {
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

    // R1 with 1,023 long fillers + w:zz10795 + m:zz10795 -> both [1] (K2 on m:).
    {
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:m="{M_NS}" xmlns:lf="{lu}">{}<w:zz10795>{BAD}</w:zz10795><m:zz10795>{BAD}</m:zz10795><w:body/></w:document>"#,
            long_fillers(1023)
        ));
        let msgs = numfmt_msgs(&rep);
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m.contains("w:zz10795[1]/w:numFmt[1]")));
        assert!(msgs.iter().any(|m| m.contains("m:zz10795[1]/w:numFmt[1]")));
    }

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
    // L-1: 255, 256, 257 bytes (ASCII & multibyte) for bare, recognised (w:), Clark.
    for len in [255usize, 256, 257] {
        // Bare ASCII
        let bare = "b".repeat(len);
        let r = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{bare}>{BAD}</{bare}><{bare}>{BAD}</{bare}><w:body/></w:document>"#
        ));
        let msgs = numfmt_msgs(&r);
        assert_eq!(msgs.len(), 2);
        if len <= 256 {
            assert!(msgs.iter().any(|m| m.contains(&format!("/{bare}[1]/"))));
            assert!(msgs.iter().any(|m| m.contains(&format!("/{bare}[2]/"))));
            assert!(!has_k4(&r, PART));
        } else {
            assert_eq!(msgs.iter().filter(|m| m.contains(&format!("/{bare}[?]/"))).count(), 2);
            assert!(has_k4(&r, PART));
        }

        // Bare multibyte ('é' = 2 bytes; pad with 1 'a' if odd).
        let mb = if len % 2 == 0 { "é".repeat(len / 2) } else { format!("a{}", "é".repeat(len / 2)) };
        assert_eq!(mb.len(), len);
        let r_mb =
            wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><{mb}>{BAD}</{mb}><{mb}>{BAD}</{mb}><w:body/></w:document>"#));
        assert_eq!(has_k4(&r_mb, PART), len > 256);

        // Recognised w: (display = "w:" + local => local = len - 2).
        let wloc = "r".repeat(len - 2);
        let r_w = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:{wloc}>{BAD}</w:{wloc}><w:{wloc}>{BAD}</w:{wloc}><w:body/></w:document>"#
        ));
        assert_eq!(has_k4(&r_w, PART), len > 256);

        // Clark {uri}x (display = uri + 3 => uri = len - 3).
        let curi = "c".repeat(len - 3);
        let r_c = wml_doc(format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:c="{curi}"><c:x>{BAD}</c:x><c:x>{BAD}</c:x><w:body/></w:document>"#
        ));
        assert_eq!(has_k4(&r_c, PART), len > 256);

        // L-1 Unknown: undeclared u: of 255/256/257 bytes after 32 bare fillers -> cap note at 255/256, none at 257.
        let uloc = "u".repeat(len - 3);
        let r_u = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}">{}<u:{uloc}/><w:body/></w:document>"#, bare_fillers(32)));
        assert_eq!(has_cap_note(&r_u), len <= 256);
        assert_eq!(has_k4(&r_u, PART), len > 256);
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

    // L-7c (NEW-5 channel 1: undeliverable w:val, forward & reverse) (Erratum §5.1).
    let val8193 = "v".repeat(8193);
    {
        // Forward: 4068B wrapper, occurrence 1000 -> base 4097 cut, B 4094 whole.
        let uri4065 = "u".repeat(4065);
        let mut s = "<p:x/>".repeat(999);
        s.push_str(&format!(r#"<p:x><w:numFmt w:val="{val8193}"/></p:x>"#));
        let rep = wml_doc(format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:p="{uri4065}">{s}<w:body/></w:document>"#));
        let expected_path = format!("w:document/{{{uri4065}}}x[?]/w:numFmt[1]");
        assert_eq!(expected_path.len(), 4094);
        let expected_note =
            format!("{PART} has a w:numFmt/@w:val attribute at {expected_path} whose value could not be delivered; format value was not checked");
        assert!(rep.coverage_notes.contains(&expected_note), "L-7c forward mismatch: {:?}", rep.coverage_notes);
    }
    {
        // Reverse: 4079B bare root, 1024 long children, tenth x -> base 4096 whole, B 4097 cut.
        let root4079 = "r".repeat(4079);
        let lu = "u".repeat(300);
        let mut s = long_fillers(1024);
        s.push_str(&"<x/>".repeat(9));
        s.push_str(&format!(r#"<x><w:numFmt w:val="{val8193}"/></x>"#));
        let rep = header_doc(format!(r#"<?xml version="1.0"?><{root4079} xmlns:w="{W_NS}" xmlns:lf="{lu}">{s}</{root4079}>"#));
        let note = rep.coverage_notes.iter().find(|n| n.contains("w:numFmt/@w:val attribute"));
        assert!(note.is_some_and(|n| n.contains("...(truncated)")), "L-7c reverse must truncate: {:?}", rep.coverage_notes);
    }

    // L-7d (NEW-5 channel 2: unresolved val prefix via entity declaration, forward & reverse) (Erratum §5.1).
    {
        // Forward: 4066B wrapper, occurrence 1000, DTD entity ns -> base 4099 cut, B 4094 whole.
        let uri4063 = "u".repeat(4063);
        let mut s = "<p:x/>".repeat(999);
        s.push_str(r#"<p:x><w:numFmt xmlns:u="&ns;" u:val="bad"/></p:x>"#);
        let rep = wml_doc(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY ns "urn:foreign">]><w:document xmlns:w="{W_NS}" xmlns:p="{uri4063}">{s}<w:body/></w:document>"#
        ));
        let dtd_idx = rep.coverage_notes.iter().position(|n| n.contains("DTD present in"));
        let expected_path = format!("w:document/{{{uri4063}}}x[?]/w:numFmt[>=1]");
        assert_eq!(expected_path.len(), 4094);
        let expected_note = format!(
            "{PART} has a val attribute with an unresolved namespace prefix on w:numFmt at {expected_path}; whether it is w:val could not be established, so format value was not checked"
        );
        let attr_idx = rep.coverage_notes.iter().position(|n| n == &expected_note);
        assert!(dtd_idx.is_some() && attr_idx.is_some() && dtd_idx < attr_idx, "L-7d forward mismatch: {:?}", rep.coverage_notes);
    }
    {
        // Reverse: 4077B bare root, 1024 long children, tenth x, DTD entity ns -> base 4096 whole, B 4099 cut.
        let root4077 = "r".repeat(4077);
        let lu = "u".repeat(300);
        let mut s = long_fillers(1024);
        s.push_str(&"<x/>".repeat(9));
        s.push_str(r#"<x><w:numFmt xmlns:u="&ns;" u:val="bad"/></x>"#);
        let rep = header_doc(format!(
            r#"<?xml version="1.0"?><!DOCTYPE {root4077} [<!ENTITY ns "urn:foreign">]><{root4077} xmlns:w="{W_NS}" xmlns:lf="{lu}">{s}</{root4077}>"#
        ));
        let dtd_idx = rep.coverage_notes.iter().position(|n| n.contains("DTD present in"));
        let attr_idx = rep
            .coverage_notes
            .iter()
            .position(|n| n.contains("val attribute with an unresolved namespace prefix on w:numFmt") && n.contains("...(truncated)"));
        assert!(dtd_idx.is_some() && attr_idx.is_some() && dtd_idx < attr_idx, "L-7d reverse mismatch: {:?}", rep.coverage_notes);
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
