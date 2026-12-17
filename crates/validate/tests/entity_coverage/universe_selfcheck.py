"""Amendment 5 universe self-check: replay the 77 critic probe positions against Expat.

For every probe ID in universe/sweep5.json (plain) and sweep5ns.json (namespace processing) this
instantiates the four declaration states (undeclared; declared before the position with ' ', 'x',
'<a/>') plus the same three declared after the position (inside the existing subset), computes the
class by Test V (varies = C, constant accept = D, constant reject = F), and asserts it equals the
class declared by Amendment 5 section 2. A mismatch is a generator defect; a D/F position that varies
with table state is a STOP. Run: PATH=~/tools/python/bin:$PATH python3 universe_selfcheck.py
"""
import json
from collections import Counter
from pathlib import Path
from xml.parsers import expat

HERE = Path(__file__).resolve().parent
probe_dir = HERE / "universe"


def oracle(xml, sep):
    p = expat.ParserCreate(namespace_separator=sep)
    try:
        p.Parse(xml.encode("utf-8"), True)
    except expat.ExpatError as e:
        return {"accept": False, "error": str(e)}
    except LookupError as e:
        return {"accept": False, "error": str(e)}
    return {"accept": True, "error": None}

c_ids = {
    "C1": {"content", "content-nested", "content-after-cdata", "content-before-endtag-open"},
    "C2": {"starttag-attr-value", "starttag-xmlns-value"},
    "C3": {"subset-attlist-default", "subset-attlist-fixed-default"},
    "C4": {"subset-entity-value-ref", "expansion-in-replacement-text",
           "expansion-in-replacement-attr", "expansion-in-attr-via-entity"},
}

def position_class(probe_id):
    for cls, ids in c_ids.items():
        if probe_id in ids:
            return cls
    if ("comment" in probe_id or probe_id.startswith("pi-") or probe_id.endswith("-pi")
            or "systemliteral" in probe_id or "system-after-public" in probe_id
            or probe_id in {"content-in-cdata", "subset-entity-value-ref-unused",
                            "subset-notation-literal", "subset-pe-value-ref"}):
        return "D"
    if probe_id.startswith("no-doctype"):
        return "F8"
    if probe_id in {"start-before-xmldecl", "epilog-misc"} or probe_id.startswith("misc-"):
        return "F1"
    if probe_id.startswith("xmldecl-"):
        return "F2"
    if probe_id.startswith("doctype-"):
        return "F3"
    if probe_id == "subset-between-decls":
        return "F4"
    if probe_id == "subset-cond-section":
        return "F6"
    if probe_id.startswith("subset-"):
        return "F5"
    return "F7"

def declaration(value):
    return "" if value is None else f"<!ENTITY t '{value}'>"

def subset_end(template):
    start = template.find("{D}")
    if start < 0:
        return -1
    if "<![INCLUDE[" in template:
        start = template.index("]]>", start) + 3
    return min(end for marker in ("]>", "]{T}>") if (end := template.find(marker, start)) >= 0)


def instantiate(template, token, value=None, trailing=False):
    decl = declaration(value)
    if trailing and "{D}" in template:
        end = subset_end(template)
        assert end > 0
        template = template[:end] + decl + template[end:]
        decl = ""
    return template.replace("{D}", decl).replace("{T}", token)

def check_probe(row, ns_row):
    probe_id, template = row["id"], row["template"]
    declared = position_class(probe_id)
    results = {}
    for name, sep, historical in (("plain", None, row), ("namespaced", "|", ns_row)):
        states = {"undeclared": None, "decl-space": " ", "decl-x": "x", "decl-markup": "<a/>"}
        outcomes = {
            state: oracle(instantiate(template, "&t;", value), sep)["accept"]
            for state, value in states.items()
        }
        assert outcomes == {key: value is True for key, value in historical["ref"].items()}, probe_id
        trailing = {
            key: oracle(instantiate(template, "&t;", value, trailing=True), sep)["accept"]
            for key, value in states.items()
            if value is not None and "{D}" in template and template.index("{T}") < subset_end(template)
        }
        verdicts = set(outcomes.values()) | set(trailing.values())
        observed = "C" if len(verdicts) == 2 else "D" if True in verdicts else "F"
        placements = [
            token for token in (" ", "<!--c-->", "x", "n", "no", "yes", "r", "")
            if oracle(instantiate(template, token, " "), sep)["accept"]
        ]
        results[name] = dict(states=outcomes, trailing_subset=trailing,
                             observed=observed, placement_control=next(iter(placements), None))
    return dict(id=probe_id, declared=declared, oracle=results)


plain = json.loads((probe_dir / "sweep5.json").read_text())
namespaced = json.loads((probe_dir / "sweep5ns.json").read_text())
assert plain["expat"] == namespaced["expat"] == expat.EXPAT_VERSION == "expat_2.11.0", expat.EXPAT_VERSION
assert len(plain["rows"]) == len(namespaced["rows"]) == 77
assert [row["id"] for row in plain["rows"]] == [row["id"] for row in namespaced["rows"]]
universe = [check_probe(row, ns_row) for row, ns_row in zip(plain["rows"], namespaced["rows"])]
mismatches = [r["id"] for r in universe if any(role["observed"] != r["declared"][0] for role in r["oracle"].values())]
counts = Counter(r["declared"][0] for r in universe)
assert counts == {"C": 12, "D": 18, "F": 47}, counts
print(json.dumps({"expat": expat.EXPAT_VERSION, "probes": len(universe), "classes": dict(counts), "mismatches": mismatches}))
assert not mismatches
