//! For every package P and every entity reference occurrence r in P: if the validator's entity
//! verifier cannot establish that Expat (namespace-processing on for rels) accepts the document
//! with r expanded, then validate(P) != Pass. And: if Expat accepts and the controls below say the
//! shape is already verifiable, the verdict stays Pass (no new false Incomplete). Verdict deltas
//! against base are exactly the documented ones: raw-% (documented), and any pre-existing false
//! Pass the matrix closes (listed explicitly in the A7 table).
//!
//! The acceptance matrix is generated: `tests/entity_coverage/generate.py` writes
//! `tests/entity_coverage/golden.jsonl` (cases with Expat's accept/reject, recorded version in the
//! meta line, and the required verdict). Expat is not a build dependency. Each test below is named
//! for its `A<axis>.<class>` group; every case id carries the full `A<axis>.<class>[.<class>]` id.
//!
//! Controls that must stay Pass (named in the golden, kind `control`): `100&#37;`
//! (`A4.control.percent-charref`), `<!--&amp;-->` (`A1.value.ctx.comment-amp-ref`),
//! `<!--&t;-->`, `<![CDATA[&t;]]>`, `<?p &t;?>` as literal text (`A2.control.*-reference-text`),
//! `<!--]]>-->` (`A2.comment.cdata-end-text`), `<x a=']]>'/>` (`A2.tag.attr-close-text`), `]]&gt;`
//! in CharData (`A4.control.close-in-chardata`), a well-formed nested `<Relationship>` in the wrong
//! place (`A4.rels.nested-relationship-wrong-place`), the {urn:q}a vs {urn:r}a pair via different
//! prefixes (`A5.control.q-vs-r-*`), the bare-alias cycle (`A4.content.bare-*`, `A4.attribute.bare-*`),
//! `&t;` alone (`A4.control.t-alone`), non-DOCTYPE documents (`A4.control.no-doctype`), the
//! declared-but-unused clean entity (`A4.control.unused-clean`) and the multi-entity clean document
//! (`A4.control.multi-entity-clean`). Negative control: `<!--&t;-->&t;`
//! (`A2.control.comment-then-reference`) stays Incomplete.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Cursor, Write};

use serde_json::Value;
use wordcraft_validate::{Verdict, validate_bytes};

const GOLDEN: &str = include_str!("../entity_coverage/golden.jsonl");

/// Expand a repeat template (`{token, unit, count}`; `{i}` in the unit is the index) in a part's text.
fn expand_text(text: &str, expand: Option<&Value>) -> String {
    let Some(ex) = expand else { return text.to_string() };
    let (token, unit, count) = (ex["token"].as_str().unwrap(), ex["unit"].as_str().unwrap(), ex["count"].as_u64().unwrap());
    let mut body = String::new();
    for i in 0..count {
        body.push_str(&unit.replace("{i}", &i.to_string()));
    }
    text.replace(token, &body)
}

fn zip_parts(parts: &serde_json::Map<String, Value>, expand: Option<&Value>) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(name.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(expand_text(text.as_str().unwrap(), expand).as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Run every golden case whose id starts with `group.`; panics listing every mismatch.
pub fn run_group(group: &str) {
    let prefix = format!("{group}.");
    let mut ran = 0usize;
    let mut mismatches = Vec::new();
    for line in GOLDEN.lines().skip(1) {
        let case: Value = serde_json::from_str(line).unwrap();
        let id = case["id"].as_str().unwrap();
        if !id.starts_with(&prefix) {
            continue;
        }
        ran += 1;
        let report = validate_bytes(&zip_parts(case["parts"].as_object().unwrap(), case.get("expand")));
        let required = case["required"].as_str().unwrap();
        let ok = if let Some(note_required) = case.get("note_required").and_then(Value::as_bool) {
            let noted = report.coverage_notes.iter().any(|n| n.contains("entity") || n.contains("replacement"));
            noted == note_required
        } else {
            match required {
                "Pass" => report.verdict == Verdict::Pass,
                _ => report.verdict == Verdict::Incomplete,
            }
        };
        if !ok {
            mismatches
                .push(format!("{id}: required {required} ({}), got {:?}; expat accept={}", case["reason"], report.verdict, case["expat"]["accept"]));
        }
    }
    assert!(ran > 0, "no golden cases for {group}");
    assert!(mismatches.is_empty(), "{group}: {} of {ran} cases differ:\n{}", mismatches.len(), mismatches.join("\n"));
}

mod ids {
    use super::run_group;
    include!("entity_coverage_golden_ids.rs");
}
