#!/usr/bin/env python3
"""Generator for the #10832 entity-coverage acceptance matrix (golden.jsonl).

Expat (CPython 3.12, pyexpat) is the oracle for accept/reject; it is NOT a build dependency. The
generator and golden are committed together. Run with CPython 3.12 first in PATH:

    PATH=~/tools/python/bin:$PATH python3 generate.py

Each golden line is one JSON object:
  id        A<axis>.<class>[.<class>]...  (the first two dotted components name the test group)
  role      extra | rels | cext | cids | main
  parts     {entry name: text}  the whole package
  host      name of the part under test
  expat     {"accept": bool, "error": str|None}  Expat on the host part (namespaces on for rels)
  required  "Pass" | "Incomplete"   (main: whether an entity coverage note is required)
  reason    why (required reason)
  kind      "matrix" | "control" | "negative-control"
The required verdict is: Incomplete when Expat rejects (entity-dependent rejection); Pass when
Expat accepts unless the construction is in the documented unmodelled set (`required()` below);
settled bare-alias-cycle controls are the one case where Expat rejects and Pass is required.
"""
import itertools
import json
import re
import sys
from pathlib import Path
from xml.parsers import expat

HERE = Path(__file__).resolve().parent
EXPECTED_EXPAT = "expat_2.11.0"

NS_W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
NS_R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
NS_REL = "http://schemas.openxmlformats.org/package/2006/relationships"
NS_W15 = "http://schemas.microsoft.com/office/word/2012/wordml"
NS_W16 = "http://schemas.microsoft.com/office/word/2016/wordml/cid"
NS_CT = "http://schemas.openxmlformats.org/package/2006/content-types"
CT = "application/vnd.openxmlformats-officedocument.wordprocessingml."
CT_MAIN = CT + "document.main+xml"
PREDEF = {"lt", "gt", "amp", "quot", "apos"}
MAX_DEPTH = 4          # nested entity inclusion levels the verifier models
MAX_EXPANSION = 1 << 20

ROLES = ("extra", "rels", "cext", "cids", "main")
# A DOCTYPE in these parts is an Error finding, so the verdict is Fail whatever the entities do: the
# golden asserts the entity coverage note instead (Amendment: main document, assert on the note).
NOTE_ROLES = ("cext", "cids", "main")


# ----------------------------------------------------------------------------- oracle
def oracle(xml, ns):
    p = expat.ParserCreate(namespace_separator="|" if ns else None)
    try:
        p.Parse(xml.encode("utf-8"), True)
    except expat.ExpatError as e:
        return {"accept": False, "error": str(e)}
    return {"accept": True, "error": None}


# ----------------------------------------------------------------------------- packages
def base_parts(extra_ct="", doc_rel=""):
    return {
        "[Content_Types].xml": f'<Types xmlns="{NS_CT}"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>{extra_ct}</Types>',
        "_rels/.rels": f'<Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>',
        "word/document.xml": f'<w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>',
        "word/_rels/document.xml.rels": f'<Relationships xmlns="{NS_REL}">{doc_rel}</Relationships>',
    }


COMMENTS = f'<w:comments xmlns:w="{NS_W}" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>'
CEXT_OK = f'<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>'


def host_text(role, doctype, attr, body):
    """The part under test. `doctype` is the full DOCTYPE text (or ''), `attr` goes on the root."""
    if role == "extra":
        return f"{doctype}<r{attr}>{body}</r>"
    if role == "rels":
        return f'{doctype}<Relationships xmlns="{NS_REL}"{attr}>{body}</Relationships>'
    if role == "cext":
        return f'{doctype}<e:commentsEx xmlns:e="{NS_W15}"{attr}>{body}<e:commentEx e:paraId="00000001"/></e:commentsEx>'
    if role == "cids":
        return f'{doctype}<c:commentsIds xmlns:c="{NS_W16}"{attr}>{body}<c:commentId c:paraId="00000001" c:durableId="00000001"/></c:commentsIds>'
    if role == "main":
        return f'{doctype}<w:document xmlns:w="{NS_W}"{attr}><w:body><w:p>{body}</w:p></w:body></w:document>'
    raise ValueError(role)


def doctype_root(role):
    return {"extra": "r", "rels": "Relationships", "cext": "e:commentsEx", "cids": "c:commentsIds", "main": "w:document"}[role]


def package(role, host):
    if role == "extra":
        parts = base_parts()
        parts["extra.xml"] = host
        return parts, "extra.xml"
    if role == "rels":
        parts = base_parts(
            extra_ct=f'<Override PartName="/word/footnotes.xml" ContentType="{CT}footnotes+xml"/>',
            doc_rel=f'<Relationship Id="rF" Type="{NS_R}/footnotes" Target="footnotes.xml"/>',
        )
        parts["word/footnotes.xml"] = f'<w:footnotes xmlns:w="{NS_W}"/>'
        parts["word/_rels/footnotes.xml.rels"] = host
        return parts, "word/_rels/footnotes.xml.rels"
    if role in ("cext", "cids"):
        parts = base_parts(
            extra_ct=f'<Override PartName="/word/comments.xml" ContentType="{CT}comments+xml"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT}commentsExtended+xml"/>'
            + (f'<Override PartName="/word/commentsIds.xml" ContentType="{CT}commentsIds+xml"/>' if role == "cids" else ""),
            doc_rel=f'<Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>'
            + ('<Relationship Id="rCID" Type="http://schemas.microsoft.com/office/2016/09/relationships/commentsIds" Target="commentsIds.xml"/>' if role == "cids" else ""),
        )
        parts["word/comments.xml"] = COMMENTS
        if role == "cext":
            parts["word/commentsExtended.xml"] = host
            return parts, "word/commentsExtended.xml"
        parts["word/commentsExtended.xml"] = CEXT_OK
        parts["word/commentsIds.xml"] = host
        return parts, "word/commentsIds.xml"
    if role == "main":
        parts = base_parts()
        parts["word/document.xml"] = host
        return parts, "word/document.xml"
    raise ValueError(role)


# ----------------------------------------------------------------------------- spec + model
class Spec:
    """A construction: ordered subset declarations plus uses. Everything the model needs is explicit.

    decls: list of tuples
      ("ent", name, literal)        <!ENTITY name "literal">  (internal general)
      ("pent", name, literal)       <!ENTITY % name "literal">
      ("attlist", elem, attr, default_literal)   <!ATTLIST elem attr CDATA "default">
      ("attlist_raw", text)         arbitrary ATTLIST text
      ("other", text)               ELEMENT / NOTATION / external entity / etc.  (unsupported)
      ("peref", name)               %name; between declarations
      ("comment", text) / ("pi", text)
      ("raw", text)                 anything (e.g. decoys); `unsupported` says whether it is modelled
    """

    def __init__(self, decls, content="", attr="", ext_id="", note=None, junk=""):
        self.junk = junk  # host-level malformed text, excluded from the entity oracle
        self.decls = decls
        self.content = content
        self.attr = attr
        self.ext_id = ext_id
        self.note = note

    def subset(self):
        out = []
        for d in self.decls:
            k = d[0]
            if k == "ent":
                out.append(f"<!ENTITY {d[1]} {quote(d[2])}>")
            elif k == "entq":
                out.append(f"<!ENTITY {d[1]} {d[3]}{d[2]}{d[3]}>")
            elif k == "pent":
                out.append(f"<!ENTITY % {d[1]} {quote(d[2])}>")
            elif k == "attlist":
                out.append(f"<!ATTLIST {d[1]} {d[2]} CDATA {quote(d[3])}>")
            elif k in ("attlist_raw", "other", "raw"):
                out.append(d[1])
            elif k == "peref":
                out.append(f"%{d[1]};")
            elif k == "comment":
                out.append(f"<!--{d[1]}-->")
            elif k == "pi":
                out.append(f"<?{d[1]}?>")
            else:
                raise ValueError(k)
        return "".join(out)

    def doctype(self, role):
        root = doctype_root(role)
        ext = f" {self.ext_id}" if self.ext_id else ""
        sub = self.subset()
        if self.decls or not self.ext_id:
            return f"<!DOCTYPE {root}{ext} [{sub}]>"
        return f"<!DOCTYPE {root}{ext}>"


def quote(lit):
    return f"'{lit}'" if '"' in lit else f'"{lit}"'


CHARREF = re.compile(r"&#(x[0-9A-Fa-f]+|[0-9]+);")
INERT = re.compile(r"<!--.*?-->|<!\[CDATA\[.*?\]\]>|<\?.*?\?>", re.S)
NAMEREF = re.compile(r"&([A-Za-z_:][-A-Za-z0-9_.:]*);")


def decode_literal(lit):
    def sub(m):
        t = m.group(1)
        try:
            return chr(int(t[1:], 16) if t[0] == "x" else int(t))
        except ValueError:
            return m.group(0)
    return CHARREF.sub(sub, lit)


def active_text(lit):
    """Decoded replacement text with comments, CDATA and PIs removed (their `&name;` is data)."""
    return INERT.sub("", decode_literal(lit))


def refs_of(lit):
    return [n for n in NAMEREF.findall(active_text(lit)) if n not in PREDEF]


def has_tag(lit):
    return re.search(r"<[A-Za-z_:/]", active_text(lit)) is not None


def entity_table(spec):
    """name -> (ordinal, literal, retained). First declaration wins; `retained` follows the use-site
    rule: declared before any construct other than a general internal entity."""
    table, unsupported, ordinal = {}, False, 0
    for d in spec.decls:
        k = d[0]
        if k in ("comment", "pi"):
            continue
        ordinal += 1
        if k in ("ent", "entq"):
            table.setdefault(d[1], (ordinal, d[2], not unsupported))
        else:
            unsupported = True
    return table


def closure(table, name):
    seen, stack, order = set(), [name], []
    while stack:
        n = stack.pop()
        if n in seen or n not in table:
            continue
        seen.add(n)
        order.append(n)
        stack.extend(refs_of(table[n][1]))
    return order


def height(table, name, trail=()):
    """Longest chain of nested inclusions below `name` (None when it reaches a cycle)."""
    if name in trail:
        return None
    if name not in table:
        return 0
    best = 0
    for r in refs_of(table[name][1]):
        h = height(table, r, trail + (name,))
        if h is None:
            return None
        best = max(best, 1 + h)
    return best


def expansion_size(table, name, memo=None, trail=()):
    memo = {} if memo is None else memo
    if name in trail:
        return 0
    if name in memo:
        return memo[name]
    if name not in table:
        return 0
    total = len(active_text(table[name][1]))
    for r in refs_of(table[name][1]):
        total += expansion_size(table, r, memo, trail + (name,))
        if total > 1 << 40:
            break
    memo[name] = total
    return total


def cycle_kind(table, name):
    """'bare' | 'real' | None for the cycle reachable from `name`."""
    kinds = []

    def walk(n, trail):
        if n in trail:
            members = trail[trail.index(n):]
            bare = all(len(refs_of(table[m][1])) == 1 and table[m][1] == f"&{refs_of(table[m][1])[0]};" for m in members)
            kinds.append("bare" if bare else "real")
            return
        if n not in table:
            return
        for r in refs_of(table[n][1]):
            walk(r, trail + [n])

    walk(name, [])
    if "real" in kinds:
        return "real"
    return "bare" if kinds else None


def cyc_members(table, names):
    out = set()
    for n in names:
        out.update(closure(table, n))
    return out


def required(role, spec, accept, defaults_ready=None, host_len=0, accepts=None):
    """The required verdict ('Pass' | 'Incomplete') and reason for a construction (Expat accepts or not).

    The unmodelled set (everything where Expat may accept but the verifier does not establish it):
      external DOCTYPE ID with any reference or default; DeclSep parameter reference before a
      default or before a use-site entity; use-site entities declared after an unsupported
      declaration; fact-invisible replacement in ordinary parts (tags or named references in
      content, any `&` in the literal for attribute use); non-predefined entity use in a rels
      attribute; any unsupported declaration in a rels subset that is used; nesting deeper than 4;
      expansion above 1 MiB; ATTLIST default rules of Amendment 4.
    """
    table = entity_table(spec)
    use_names = [n for n in NAMEREF.findall(spec.content + " " + spec.attr) if n not in PREDEF]
    content_uses = [n for n in NAMEREF.findall(strip_tags_attr(spec.content, True)) if n not in PREDEF]
    attr_uses = [n for n in NAMEREF.findall(spec.attr + " " + strip_tags_attr(spec.content, False)) if n not in PREDEF]
    # defaults
    ordinal, taint_at, default_uses = 0, None, []
    unsupported_any = False
    for d in spec.decls:
        k = d[0]
        if k in ("comment", "pi"):
            continue
        ordinal += 1
        if k in ("attlist", "attlist_raw"):
            lit = d[3] if k == "attlist" else d[1]
            for name in (refs_in_quotes(lit) if k == "attlist_raw" else [n for n in NAMEREF.findall(d[3]) if n not in PREDEF]):
                default_uses.append((ordinal, name))
        if k == "peref":
            taint_at = ordinal if taint_at is None else min(taint_at, ordinal)
        if k not in ("ent", "entq"):
            unsupported_any = True
    has_refs = bool(use_names) or bool(default_uses)
    # settled control: bare alias cycles in content / explicit attributes expand to nothing, so they
    # contribute neither facts nor loss in an ordinary part. In rels the readers keep base behaviour
    # (Incomplete: Expat rejects, and no rels fact path models a recursive reference).
    if not accept:
        bare = [n for n in use_names if n in table and cycle_kind(table, n) == "bare"]
        if role == "rels" or not bare or default_uses or spec.ext_id or any(n not in table for n in use_names):
            return "Incomplete", "expat-reject"
        emptied = [(d[0], d[1], "") + tuple(d[3:]) if d[0] in ("ent", "entq") and d[1] in cyc_members(table, bare) else d for d in spec.decls]
        sub = Spec(emptied, spec.content, spec.attr, spec.ext_id)
        if accepts is not None and not accepts(sub):
            return "Incomplete", "expat-reject"
        req, reason = required(role, sub, True, host_len=host_len)
        return (req, "bare-alias-cycle" if req == "Pass" else reason)
    if spec.ext_id and has_refs:
        return "Incomplete", "unmodelled-external-id"
    for ordinal_p, name in default_uses:
        if taint_at is not None and taint_at < ordinal_p:
            return "Incomplete", "unmodelled-dtd-taint"
        if name not in table or table[name][0] >= ordinal_p:
            return "Incomplete", "dtd-default-not-yet-declared"
        if role == "rels":
            return "Incomplete", "rels-dtd-default"
        for m in closure(table, name):
            if table[m][0] >= ordinal_p:
                return "Incomplete", "dtd-default-not-yet-declared"
        if cycle_kind(table, name):
            return "Incomplete", "dtd-default-recursive"
        if (height(table, name) or 0) > MAX_DEPTH or expansion_size(table, name) > MAX_EXPANSION:
            return "Incomplete", "budget"
    if role == "rels" and any(d[0] not in ("comment", "pi") and "ATTLIST" in Spec([d]).subset() for d in spec.decls):
        return "Incomplete", "rels-dtd-default"
    if role == "rels" and (use_names or default_uses):
        for n in use_names:
            for m in closure(table, n):
                if any(NAMEREF.search(t) for t in re.findall(r"<[^>]*>", INERT.sub("", table[m][1])) if any(g not in PREDEF for g in NAMEREF.findall(t))):
                    return "Incomplete", "rels-attribute-entity"
        for n in use_names:
            if expansion_size(table, n) > 2 * host_len + 8192:
                return "Incomplete", "rels-expansion-limit"
    for n in ([] if role == "rels" else use_names):
        for m in closure(table, n):
            if any(ord(ch) > 127 for t in re.findall(r"</?[^\s>/!?][^\s>/]*", table[m][1]) for ch in t):
                return "Incomplete", "unmodelled-name-class"
    if role == "rels" and unsupported_any and (use_names or default_uses):
        return "Incomplete", "rels-unresolved-subset"
    for ctx, names in (("c", content_uses), ("a", attr_uses)):
        for n in names:
            if n not in table:
                return "Incomplete", "undeclared"
            if role != "rels" or True:
                if any(not table[m][2] for m in closure(table, n)):
                    return "Incomplete", "unresolved-subset"
            h = height(table, n)
            if h is None:
                return "Incomplete", "cycle"
            if h > MAX_DEPTH:
                return "Incomplete", "depth"
            if expansion_size(table, n) > MAX_EXPANSION:
                return "Incomplete", "budget"
            if role == "rels":
                if ctx == "a":
                    return "Incomplete", "rels-attribute-entity"
                continue
            if ctx == "c" and any(has_tag(table[m][1]) or refs_of(table[m][1]) for m in closure(table, n)[:1]):
                return "Incomplete", "facts-unexamined"
            if ctx == "a" and any("&" in table[m][1] for m in closure(table, n)):
                return "Incomplete", "facts-unexamined"
    return "Pass", "ok"


def refs_in_quotes(decl):
    out = []
    for lit in re.findall(r'"([^"]*)"|\'([^\']*)\'', decl):
        for part in lit:
            out.extend(n for n in NAMEREF.findall(part) if n not in PREDEF)
    return out


def strip_tags_attr(body, want_text):
    """Split a body into text-position (want_text) or tag-attribute-position pieces."""
    body = INERT.sub("", body)
    if want_text:
        return re.sub(r"<[^>]*>", " ", body)
    return " ".join(re.findall(r"<[^>]*>", body))


# ----------------------------------------------------------------------------- case assembly
CASES = []
SEEN = set()
OBSERVED_OUT_OF_SCOPE = []


def expand_text(text, expand):
    """Expand a repeat template: `expand` = {token, unit, count}; `{i}` in the unit is the index."""
    if not expand:
        return text
    return text.replace(expand["token"], "".join(expand["unit"].replace("{i}", str(i)) for i in range(expand["count"])))


def add(cid, role, spec, kind="matrix", required_override=None, note_expect=None, extra_attr="", note_only=False, expand=None):
    assert cid not in SEEN, cid
    SEEN.add(cid)
    attr = (" " + spec.attr if spec.attr else "") + extra_attr
    doc = spec.doctype(role)
    host = host_text(role, doc, attr, spec.content)
    oracle_body = spec.content.replace(spec.junk, "") if spec.junk else spec.content
    accept = oracle(expand_text(host_text(role, doc, attr, oracle_body), expand), role == "rels")
    host_accepts = oracle(expand_text(host, expand), role == "rels")
    full = Spec(spec.decls, oracle_body, spec.attr, spec.ext_id)
    req, reason = required(role, full, accept["accept"], host_len=len(host), accepts=lambda sp: oracle(host_text(role, sp.doctype(role), attr, oracle_body), role == "rels")["accept"])
    if spec.junk and role == "rels" and req == "Pass" and spec.junk != "]]>":
        # a malformed relationships part is read as written: Incomplete on both bases whatever the entities do
        req, reason = "Incomplete", "rels-host-malformed"
    if required_override:
        req, reason = required_override
    parts, host_name = package(role, host)
    CASES.append({
        "id": cid, "role": role, "host": host_name, "parts": parts, "expat": accept, "host_expat_accept": host_accepts["accept"],
        "required": req, "reason": reason, "kind": kind,
        **({"ext": True} if spec.ext_id else {}), **({"note_only": True} if note_only else {}), **({"expand": expand} if expand else {}),
    })


def ent(n, v):
    return ("ent", n, v)


def attr_use(n, name="a"):
    return f'{name}="&{n};"'


def use_variants(name):
    """(label, body, attr) triples: a reference in content and in an attribute of the root."""
    return [("content", f"&{name};", ""), ("attr", "", attr_use(name))]


def roles_for(label):
    return {"all": ROLES, "ord": ("extra", "cext", "cids"), "extra": ("extra",), "rels": ("rels",), "xr": ("extra", "rels")}[label]


def sweep(prefix, decls, uses=None, roles="xr", kind="matrix", **kw):
    """One case per (use context, role): the A1/A2 × A4 interaction."""
    for label, body, attr in uses or use_variants("t"):
        for role in roles_for(roles):
            add(f"{prefix}.{label}.{role}", role, Spec(decls, body, attr), kind=kind, **kw)


# ============================================================================= A1
def gen_a1():
    values = [
        ("clean", "text"),
        ("empty", ""),
        ("char.tab", "a&#9;b"), ("char.lf", "a&#10;b"), ("char.cr", "a&#13;b"), ("char.fffd", "a&#xFFFD;b"),
        ("char.u10000", "a&#x10000;b"),
        ("char.rawtab", "a\tb"),
        ("char.illegal-null", "a&#0;b"), ("char.illegal-fffe", "a&#xFFFE;b"), ("char.illegal-ffff", "a&#xFFFF;b"),
        ("char.illegal-surrogate", "a&#xD800;b"), ("char.out-of-range", "a&#x110000;b"), ("char.illegal-1", "a&#1;b"),
        ("ref.complete", "a&amp;b"), ("ref.unterminated", "a&amp b"), ("ref.empty-name", "a&;b"),
        ("ref.named-undeclared", "a&q;b"),
        ("num.dec", "&#65;"), ("num.hex", "&#x41;"), ("num.bad-semicolon", "&#;"), ("num.bad-hex-empty", "&#x;"),
        ("num.bad-hex-g", "&#xg;"), ("num.unterminated", "&#12"), ("num.upper-x", "&#X41;"), ("num.sign", "&#+65;"),
        ("amp.space", "a & b"), ("amp.eof", "a &"), ("amp.digit", "a &1 b"), ("amp.lt", "a &< b"), ("amp.semi", "a &; b"),
        ("pct.start", "%a"), ("pct.middle", "a%b"), ("pct.end", "a%"), ("pct.adjacent-ref", "&amp;%"),
        ("pct.pe-ref", "%p;"), ("pct.pe-ref-adjacent", "x&amp;%p;"),
        ("pct.dec", "100&#37;"), ("pct.hex", "100&#x25;"), ("pct.dec-pe", "&#37;p;"),
        ("quote.double-in-single", 'a"b'), ("quote.single-in-double", "a'b"),
        ("ctx.comment-amp", "<!-- & -->"), ("ctx.comment-amp-semi", "<!--&;-->"), ("ctx.cdata-amp", "<![CDATA[&]]>"),
        ("ctx.pi-amp", "<?p &?>"), ("ctx.comment-amp-ref", "<!--&amp;-->"), ("ctx.cdata-amp-ref", "<![CDATA[&amp;]]>"),
        ("ctx.pi-amp-ref", "<?p &amp;?>"),
    ]
    for name, v in values:
        # the declaration itself is judged whether or not it is used
        sweep(f"A1.value.{name}", [ent("t", v)])
        add(f"A1.value.{name}.unused.extra", "extra", Spec([ent("t", v)], "", ""))
        add(f"A1.value.{name}.unused.rels", "rels", Spec([ent("t", v)], "", ""))
    # quote styles through the raw declaration text
    for label, lit, q in [("double", "x", '"'), ("single", "x", "'"), ("single-with-double", 'a"b', "'"), ("double-with-single", "a'b", '"'),
                          ("single-with-ref", "a&amp;b", "'"), ("double-with-ref", "a&amp;b", '"')]:
        sweep(f"A1.quote.{label}", [("entq", "t", lit, q)])
    # declaration kinds around the declaration (A1 x declaration kinds), then a use-site reference
    kinds = {
        "general": [],
        "parameter": [("pent", "p", "x")],
        "parameter-ref-after": [("pent", "p", "x"), ("peref", "p")],
        "external-entity": [("other", '<!ENTITY ex SYSTEM "x.ent">')],
        "unparsed-entity": [("other", '<!ENTITY ux SYSTEM "x.ent" NDATA n>'), ("other", '<!NOTATION n SYSTEM "n">')],
        "attlist": [("attlist", "r", "a", "x")],
        "notation": [("other", '<!NOTATION n SYSTEM "n">')],
        "element": [("other", "<!ELEMENT r ANY>")],
        "comment": [("comment", " c ")],
        "pi": [("pi", "p d")],
    }
    for kname, pre in kinds.items():
        for after in (False, True):
            decls = (pre + [ent("t", "safe")]) if not after else ([ent("t", "safe")] + pre)
            sweep(f"A1.declkind.{kname}.{'after' if after else 'before'}", decls)
    sweep("A1.declkind.duplicate-first-wins", [ent("t", "safe"), ent("t", "]]>")])
    sweep("A1.declkind.duplicate-first-bad", [ent("t", "]]>"), ent("t", "safe")])
    # decoys: text that looks like a declaration but sits in a comment / PI / PE value / literal
    decoys = {
        "comment": [("comment", ' <!ENTITY t "decoy"> '), ent("u", "safe")],
        "pi": [("pi", 'x <!ENTITY t "decoy">'), ent("u", "safe")],
        "pe-value": [("pent", "p", '<!ENTITY t "decoy">'), ent("u", "safe")],
        "systemliteral": [("other", '<!ENTITY ex SYSTEM "<!ENTITY t \'decoy\'>">'), ent("u", "safe")],
        "attlist-default": [("attlist_raw", "<!ATTLIST r a CDATA '<!ENTITY t \"decoy\">'>"), ent("u", "safe")],
    }
    for name, decls in decoys.items():
        sweep(f"A1.decoy.{name}", decls, uses=[("content", "&t;", ""), ("attr", "", attr_use("t")), ("other", "&u;", "")])
    # a quoted literal that is not an ATTLIST default is not a default use (forward `t`, nothing consumes it)
    for role in ("extra", "rels"):
        ovr = ("Incomplete", "rels-unsupported-declaration") if role == "rels" else None
        add(f"A1.decoy.notation-literal-forward.{role}", role, Spec([("other", '<!NOTATION n SYSTEM "&t;">'), ent("t", "safe")], "", ""), kind="control", required_override=ovr)
        add(f"A1.decoy.external-entity-literal-forward.{role}", role, Spec([("other", '<!ENTITY x SYSTEM "&t;">'), ent("t", "safe")], "", ""), kind="control", required_override=ovr)
    # predefined-name redeclaration
    for label, decls in [("plain", [ent("lt", "x")]), ("charref", [ent("lt", "&#38;#60;")]), ("markup", [ent("lt", "<b/>")]),
                         ("amp-markup", [ent("amp", "<b/>")]), ("gt-markup", [ent("gt", "<b/>")])]:
        for ctx_label, body, attr in [("content", "&lt;&amp;&gt;", ""), ("attr", "", 'a="&lt;&amp;&gt;"')]:
            for role in ("extra", "rels"):
                add(f"A1.predefined.{label}.{ctx_label}.{role}", role, Spec(decls, body, attr))
    for role in ("extra", "rels"):
        add(f"A1.predefined.nested.{role}", role, Spec([ent("lt", "<b/>"), ent("t", "a&lt;b")], "&t;", ""))
        add(f"A1.predefined.nested-attr.{role}", role, Spec([ent("lt", "<b/>"), ent("t", "a&lt;b")], "", attr_use("t")))
    # controls: references-like text inside literals that are not EntityValues
    ctrl = {
        "systemliteral-amp": [("other", '<!ENTITY ex SYSTEM "a&t;b%c">')],
        "notation-literal": [("other", '<!NOTATION n SYSTEM "a&t;b%c">')],
        "comment": [("comment", " &t; %p; ")],
        "pi": [("pi", "x &t; %p;")],
    }
    for name, decls in ctrl.items():
        for role in ("extra", "rels"):
            add(f"A1.control.{name}.{role}", role, Spec(decls + [ent("u", "ok")], "&u;", ""), kind="control")
    # character-reference spelled references (C5 / D6)
    ch = {
        "before": [ent("a", "&#38;t;"), ent("t", "x")],
        "after-decl": [ent("t", "x"), ent("a", "&#38;t;")],
        "undeclared": [ent("a", "&#38;t;")],
        "split": [ent("a", "&#38;t"), ent("b", ";"), ent("t", "x")],
        "markup-target": [ent("a", "&#38;t;"), ent("t", "<b/>")],
        "cycle": [ent("a", "&#38;a;")],
    }
    for name, decls in ch.items():
        for label, body, attr in [("content", "&a;", ""), ("attr", "", attr_use("a")), ("content-split", "&a;&b;", "")]:
            if "split" not in name and label == "content-split":
                continue
            for role in ("extra", "rels"):
                add(f"A1.charref-amp.{name}.{label}.{role}", role, Spec(decls, body, attr))
    for name, decls, body in [
        ("unused-undeclared", [ent("a", "&#38;t;")], ""),
        ("unused-undeclared-split", [ent("a", "&#38;t"), ent("b", ";")], ""),
    ]:
        for role in ("extra", "rels"):
            add(f"A1.charref-amp.{name}.{role}", role, Spec(decls, body, ""))
    # data controls (class D): the reference text is not a reference
    for label, body, attr in [("content", "&#38;t;", ""), ("attr", "", 'a="&#38;t;"'), ("content-amp", "&amp;t;", ""), ("attr-amp", "", 'a="&amp;t;"')]:
        for role in ("extra", "rels", "cext", "cids"):
            add(f"A1.charref-amp.data.{label}.{role}", role, Spec([], body, attr), kind="control")
        for role in ("extra", "rels"):
            add(f"A1.charref-amp.data-decl.{label}.{role}", role, Spec([ent("t", "x")], body, attr), kind="control")
    for role in ("extra", "rels"):
        add(f"A1.charref-amp.data-expanded.{role}", role, Spec([ent("t", "x"), ent("a", "&amp;t;")], "&a;", ""), kind="control")
        add(f"A1.charref-amp.data-unexpanded.{role}", role, Spec([ent("a", "&amp;t;")], "", ""), kind="control")
    # declaration cap (Limits::default().facts = 200_000 entity declarations): at the cap and one past it
    cap = 200_000
    for role in ("extra",):  # rels has its own, lower declaration-examination limit (pre-existing; not this cell)
        for label, count, req in (("at-cap", cap - 1, ("Pass", "cap-ok")), ("past-cap", cap, ("Incomplete", "declaration-cap"))):
            add(f"A1.declkind.cap.{label}.{role}", role, Spec([("raw", "{{N}}"), ent("t", "safe")], "&t;", ""), required_override=req,
                expand={"token": "{{N}}", "unit": '<!ENTITY e{i} "x">', "count": count})
    sweep("A1.declkind.after-unsupported", [("other", "<!ELEMENT r ANY>"), ent("t", "safe")])


# ============================================================================= A2
def gen_a2():
    texts = [
        ("chardata.plain", "text"),
        ("chardata.close-literal", "a]]>b"), ("chardata.close-gt", "a]]&gt;b"), ("chardata.close-dec", "a]]&#62;b"),
        ("chardata.close-hex", "a]]&#x3E;b"), ("chardata.close-split-ref", "a&#93;]&#62;b"),
        ("chardata.close-bracket-gt-ref", "]&gt;"), ("chardata.lt-charref", "a&#60;b"), ("chardata.single-close", "]>"),
        ("chardata.amp-charref", "a&#38;#60;b"),
        ("comment.valid", "<!-- c -->"), ("comment.double-dash", "<!-- a -- b -->"), ("comment.triple-end", "<!-- a --->"),
        ("comment.empty-close", "<!-->"), ("comment.dash-open", "<!--->"), ("comment.cdata-end-text", "<!--]]>-->"),
        ("comment.ref-text", "<!--&t;-->"), ("comment.ref-text-then-text", "<!--&t;-->x"), ("comment.unterminated", "<!-- a"),
        ("cdata.valid", "<![CDATA[ x ]]>"), ("cdata.unterminated", "<![CDATA[ x"), ("cdata.ref-text", "<![CDATA[&t;]]>"),
        ("cdata.nested-close", "<![CDATA[a]]>b]]>"), ("cdata.empty", "<![CDATA[]]>"), ("cdata.lt", "<![CDATA[<a>]]>"),
        ("pi.valid", "<?p d?>"), ("pi.no-data", "<?p?>"), ("pi.target-xml", "<?xml d?>"), ("pi.target-XML", "<?XML d?>"),
        ("pi.target-xml-ci", "<?xMl d?>"), ("pi.colon-target", "<?a:b d?>"), ("pi.no-target", "<? d?>"), ("pi.empty", "<??>"),
        ("pi.unterminated", "<?p d"), ("pi.ref-text", "<?p &t;?>"), ("pi.target-name-char", "<?p-q d?>"),
        ("tag.empty", "<a/>"), ("tag.start-end", "<a></a>"), ("tag.mismatch", "<a></b>"), ("tag.unclosed", "<a>"), ("tag.stray-end", "</a>"),
        ("tag.nested", "<a><b/></a>"), ("tag.name-digit", "<1a/>"), ("tag.name-colon", "<a:b/>"), ("tag.name-unicode", "<é/>"),
        ("tag.space-before-close", "<a />"), ("tag.end-space", "<a></a >"), ("tag.slash-space", "<a/ >"),
        ("tag.attr-dq", '<a b="1"/>'), ("tag.attr-sq", "<a b='1'/>"), ("tag.attr-unquoted", "<a b=1/>"), ("tag.attr-no-value", "<a b/>"),
        ("tag.attr-dup", '<a b="1" b="2"/>'), ("tag.attr-lt", '<a b="<"/>'), ("tag.attr-amp-bad", '<a b="&"/>'),
        ("tag.attr-amp-ok", '<a b="&amp;"/>'), ("tag.attr-ref", '<a b="&t;"/>'), ("tag.attr-charref", '<a b="&#65;"/>'),
        ("tag.attr-no-space", '<a b="1"c="2"/>'), ("tag.attr-eq-space", '<a b = "1"/>'), ("tag.attr-close-text", "<a b=']]>'/>"),
        ("tag.attr-quote-mix", "<a b='&quot;'/>"), ("tag.attr-newline", '<a\nb="1"/>'),
        ("tag.doctype-inside", "<!DOCTYPE a>"), ("tag.lt-alone", "a<b"), ("tag.lt-end", "a<"),
        ("mix.text-tag", "x<a/>y"), ("mix.comment-tag", "<!--c--><a/>"),
    ]
    for name, v in texts:
        # the replacement defines `t`; `t` inside a comment/CDATA/PI refers to an undeclared name on purpose
        for role in ("extra", "rels", "cext", "cids"):
            add(f"A2.{name}.content.{role}", role, Spec([ent("e", v)], "&e;", ""))
        for role in ("extra", "rels"):
            add(f"A2.{name}.attr.{role}", role, Spec([ent("e", v)], "", attr_use("e")))
        add(f"A2.{name}.unused.extra", "extra", Spec([ent("e", v)], "", ""))
    # cross-entity balance: opened here, closed there
    for label, decls, body in [
        ("open-close-split", [ent("o", "<a>"), ent("c", "</a>")], "&o;&c;"),
        ("open-then-text-then-close", [ent("o", "<a>"), ent("c", "</a>")], "&o;x&c;"),
        ("balanced-pair", [ent("o", "<a></a>")], "&o;"),
        ("close-only", [ent("c", "</a>")], "<a>&c;"),
        ("nested-balanced", [ent("o", "<a>&i;</a>"), ent("i", "<b/>")], "&o;"),
        ("nested-unbalanced-inner", [ent("o", "<a>&i;</a>"), ent("i", "<b>")], "&o;"),
        ("tag-built-from-two", [ent("l", "<a"), ent("r2", "/>")], "&l;&r2;"),
        ("attr-in-entity-tag", [ent("o", '<a b="&u;"/>'), ent("u", "v")], "&o;"),
        ("attr-in-entity-tag-bad", [ent("o", '<a b="&u;"/>'), ent("u", "<")], "&o;"),
        ("attr-in-entity-tag-undeclared", [ent("o", '<a b="&zz;"/>')], "&o;"),
        ("ref-in-entity-tag-name", [ent("o", "<&u;/>"), ent("u", "a")], "&o;"),
    ]:
        for role in ("extra", "rels", "cext"):
            add(f"A2.cross-entity.{label}.{role}", role, Spec(decls, body, ""))
    # controls: inert reference text
    for label, v in [("comment", "<!--&t;-->"), ("cdata", "<![CDATA[&t;]]>"), ("pi", "<?p &t;?>")]:
        for role in ("extra", "rels"):
            add(f"A2.control.{label}-reference-text.{role}", role, Spec([ent("e", v)], "&e;", ""), kind="control")
            add(f"A2.control.{label}-reference-text-t-declared.{role}", role, Spec([ent("e", v), ent("t", "x")], "&e;", ""), kind="control")
    for role in ("extra", "rels"):
        add(f"A2.control.comment-then-reference.{role}", role, Spec([ent("t", "<!--&t;-->&t;")], "&t;", ""), kind="negative-control")
        add(f"A2.control.comment-then-reference-unused.{role}", role, Spec([ent("t", "<!--&t;-->&t;")], "", ""), kind="negative-control")


# ============================================================================= A3
KINDS = {
    "safe": ("s", "text"),
    "bad-data": ("d", "]]>"),
    "bad-markup": ("m", "<a>"),
    "bare-alias": ("b", "&s;"),
    "self-cycle": ("c1", "&c1;"),
    "two-cycle": ("c2", "&c3;"),
    "three-cycle": ("k1", "&k2;"),
    "undeclared-ref": ("u", "&zz;"),
}


def graph_decls():
    return [
        ent("s", "text"), ent("d", "]]>"), ent("m", "<a>"), ent("b", "&s;"), ent("c1", "&c1;"),
        ent("c2", "&c3;"), ent("c3", "&c2;"), ent("k1", "&k2;"), ent("k2", "&k3;"), ent("k3", "&k1;"),
        ent("u", "&zz;"), ent("x", "unused"),
    ]


def gen_a3():
    names = ["s", "d", "m", "b", "c1", "c2", "k1", "u"]
    decls = graph_decls()
    # every ordering of 3 references, with and without repeats
    for combo in itertools.product(names, repeat=3):
        body = "".join(f"&{n};" for n in combo)
        add(f"A3.order.{'-'.join(combo)}.content.extra", "extra", Spec(decls, body, ""))
    for combo in itertools.permutations(names[:5], 3):
        body = "".join(f"&{n};" for n in combo)
        add(f"A3.order.{'-'.join(combo)}.content.rels", "rels", Spec(decls, body, ""))
        add(f"A3.order.{'-'.join(combo)}.content.cext", "cext", Spec(decls, body, ""))
    for combo in itertools.permutations(["s", "d", "c1", "b"], 3):
        add(f"A3.order.{'-'.join(combo)}.attr.extra", "extra", Spec(decls, "", " ".join(f'a{i}="&{n};"' for i, n in enumerate(combo))))
    # single-entity shapes in each context and role
    for n in names + ["c3", "k2", "x"]:
        for label, body, attr in [("content", f"&{n};", ""), ("attr", "", attr_use(n))]:
            for role in ROLES:
                add(f"A3.single.{n}.{label}.{role}", role, Spec(decls, body, attr))
    # unused entity sets
    for n in names:
        for role in ("extra", "rels"):
            add(f"A3.unused.{n}.{role}", role, Spec([d for d in decls if d[1] == n or d[1] in ("s",)], "", ""))
    add("A3.unused.all.extra", "extra", Spec(decls, "", ""))
    add("A3.unused.all.rels", "rels", Spec(decls, "", ""))
    # alias chains
    for length in range(1, 8):
        chain = [ent(f"e{i}", f"&e{i+1};") for i in range(length)] + [ent(f"e{length}", "end")]
        for label, body, attr in [("content", "&e0;", ""), ("attr", "", attr_use("e0"))]:
            for role in ("extra", "rels", "cext"):
                add(f"A3.chain.depth{length}.{label}.{role}", role, Spec(chain, body, attr))
        chain_text = [ent(f"e{i}", f"x&e{i+1};") for i in range(length)] + [ent(f"e{length}", "end")]
        for role in ("extra", "rels"):
            add(f"A3.chain-text.depth{length}.content.{role}", role, Spec(chain_text, "&e0;", ""))
        chain_cycle = [ent(f"e{i}", f"&e{i+1};") for i in range(length)] + [ent(f"e{length}", "&e0;")]
        for role in ("extra", "rels"):
            add(f"A3.chain-cycle.depth{length}.content.{role}", role, Spec(chain_cycle, "&e0;", ""))
    # declaration order: alias to a later-declared target used at a use site
    for role in ("extra", "rels", "cext", "cids"):
        add(f"A3.declaration-order.alias-first.content.{role}", role, Spec([ent("a", "&t;"), ent("t", "x")], "&a;", ""))
        add(f"A3.declaration-order.alias-first.attr.{role}", role, Spec([ent("a", "&t;"), ent("t", "x")], "", attr_use("a")))
        add(f"A3.declaration-order.target-first.content.{role}", role, Spec([ent("t", "x"), ent("a", "&t;")], "&a;", ""))
    # fan-out and amplification (bisected against Expat's own limits)
    for width in (2, 5, 10):
        for depth in range(1, 8):
            decls_amp = [ent("l0", "x")] + [ent(f"l{i}", f"&l{i-1};" * width) for i in range(1, depth + 1)]
            for role in ("extra", "rels"):
                add(f"A3.amplification.w{width}.d{depth}.content.{role}", role, Spec(decls_amp, f"&l{depth};", ""))
    # expansion-size budget boundary through fan-out: size = replacement bytes of f (3 per `&w;`) + 1 per
    # expansion = 4 * count against MAX_EXPANSION = 1 MiB. (The work budget scales with the subset and
    # cannot be exceeded by one fan-out; its own boundary is the lib test with a 5-unit budget.)
    for role in ("extra", "rels"):
        for label, count, req in (("at-size-budget", 262_144, ("Pass", "ok") if role == "rels" else ("Incomplete", "facts-unexamined")), ("past-size-budget", 262_145, ("Incomplete", "budget"))):
            add(f"A3.fanout.{label}.{role}", role, Spec([ent("w", "y"), ("raw", '<!ENTITY f "{{N}}">')], "&f;", ""), required_override=req,
                expand={"token": "{{N}}", "unit": "&w;", "count": count})
    for count in (10, 100, 1000):
        wide = [ent("w", "y")] + [ent("f", "&w;" * count)]
        add(f"A3.fanout.{count}.content.extra", "extra", Spec(wide, "&f;", ""))
        add(f"A3.fanout.{count}.content.rels", "rels", Spec(wide, "&f;", ""))
    # undeclared target
    for label, spec in [
        ("internal-only", Spec([ent("x", "y")], "&t;", "")),
        ("empty-subset", Spec([], "&t;", "")),
        ("external-id-no-subset", Spec([], "&t;", "", ext_id='SYSTEM "x.dtd"')),
        ("external-id-with-subset", Spec([ent("x", "y")], "&t;", "", ext_id='SYSTEM "x.dtd"')),
        ("pe-reference", Spec([("pent", "p", "x"), ("peref", "p")], "&t;", "")),
    ]:
        for role in ("extra", "rels", "cext"):
            add(f"A3.undeclared.{label}.content.{role}", role, Spec(spec.decls, spec.content, spec.attr, spec.ext_id))
            add(f"A3.undeclared.{label}.attr.{role}", role, Spec(spec.decls, "", attr_use("t"), spec.ext_id))
    # the empty DOCTYPE with no subset at all
    for role in ("extra", "rels"):
        add(f"A3.undeclared.no-subset.content.{role}", role, Spec([], "&t;", ""), required_override=None)


# ============================================================================= A4
def gen_a4():
    base = [ent("t", "safe"), ent("m", "<a/>"), ent("d", "]]>")]
    for role in ROLES:
        for name in ("t", "m", "d"):
            for label, body, attr in [
                ("content", f"&{name};", ""), ("attr", "", attr_use(name)),
                ("content-then-attr", f"&{name};", attr_use(name)),
            ]:
                add(f"A4.use.{name}.{label}.{role}", role, Spec(base, body, attr))
            # both contexts in one part, each order, via a nested element carrying the attribute
            if role in ("extra",):
                add(f"A4.use.{name}.attr-then-content.{role}", role, Spec(base, f'<x a="&{name};"/>&{name};', ""))
                add(f"A4.use.{name}.content-then-attr-elem.{role}", role, Spec(base, f'&{name};<x a="&{name};"/>', ""))
            if role == "rels":
                add(f"A4.use.{name}.attr-then-content.{role}", role, Spec(base, f'<Relationship Id="r1" Type="http://x/y" Target="&{name};"/>&{name};', ""))
                add(f"A4.use.{name}.content-then-attr-elem.{role}", role, Spec(base, f'&{name};<Relationship Id="r1" Type="http://x/y" Target="&{name};"/>', ""))
    # references inside comment / CDATA / PI of the host (controls)
    for role in ROLES:
        for label, body in [("comment", "<!-- &t; &zz; -->"), ("cdata", "<![CDATA[&t; &zz;]]>"), ("pi", "<?p &t; &zz;?>")]:
            add(f"A4.host-inert.{label}.{role}", role, Spec(base, body, ""), kind="control")
        add(f"A4.host-inert.comment-and-cycle-neighbour.{role}", role, Spec([ent("c1", "&c1;")], "<!-- &c1; -->", ""), kind="control")
    # rels: well-formed nested Relationship in the wrong place (control) and entity-carried
    nested = '<Relationship Id="r9" Type="http://x/y" Target="t"/>'
    add("A4.rels.nested-relationship-wrong-place.literal", "rels", Spec([], f"<Relationship Id='r1' Type='http://x/y' Target='t'>{nested}</Relationship>", ""), kind="control", note_only=True)
    add("A4.rels.nested-relationship-wrong-place.entity", "rels", Spec([ent("n", nested)], "&n;", ""), kind="control", note_only=True)
    add("A4.rels.nested-relationship-in-relationship.entity", "rels", Spec([ent("n", nested)], f"<Relationship Id='r1' Type='http://x/y' Target='t'>&n;</Relationship>", ""), kind="control", note_only=True)
    add("A4.rels.relationship-entity.content", "rels", Spec([ent("n", '<Relationship Id="r2" Type="http://x/y" Target="u"/>')], "&n;", ""), kind="control", note_only=True)
    add("A4.rels.relationship-entity.attr-target", "rels", Spec([ent("v", "u")], '<Relationship Id="r2" Type="http://x/y" Target="&v;"/>', ""))
    # controls: no-DOCTYPE documents (untouched fast path), unused clean entity, multi-entity clean document
    for role in ROLES:
        add(f"A4.control.no-doctype.{role}", role, Spec([], "", ""), kind="control")
        add(f"A4.control.unused-clean.{role}", role, Spec([ent("t", "ok")], "", ""), kind="control")
        add(f"A4.control.multi-entity-clean.{role}", role, Spec([ent("a", "1"), ent("b", "2"), ent("c", "&a;&b;")], "&a;&b;", ""), kind="control")
        add(f"A4.control.t-alone.{role}", role, Spec([ent("t", "ok")], "&t;", ""), kind="control")
        add(f"A4.control.percent-charref.{role}", role, Spec([ent("t", "100&#37;")], "&t;", ""), kind="control")
        add(f"A4.control.close-in-chardata.{role}", role, Spec([], "]]&gt;", ""), kind="control")
        add(f"A4.control.close-in-attr.{role}", role, Spec([], "", "a=']]>'"), kind="control")


# ============================================================================= A5
def gen_a5():
    U1, U2 = "urn:q", "urn:r"
    cases = [
        ("same-expanded-via-prefixes", [ent("o", f'<x xmlns:p="{U1}" xmlns:q="{U1}" p:a="1" q:a="2"/>')], "&o;"),
        ("different-uri-same-local", [ent("o", f'<x xmlns:p="{U1}" xmlns:q="{U2}" p:a="1" q:a="2"/>')], "&o;"),
        ("inherited-binding-duplicate", [ent("o", '<x p:a="1" q:a="2"/>')], "&o;"),
        ("inherited-binding-different", [ent("o", '<x p:a="1" q:a="2"/>')], "&o;"),
        ("local-overrides-inherited", [ent("o", f'<x xmlns:p="{U2}" p:a="1" q:a="2"/>')], "&o;"),
        ("default-ns-vs-prefixed", [ent("o", f'<x xmlns="{U1}" xmlns:p="{U1}" a="1" p:a="2"/>')], "&o;"),
        ("unbound-element-prefix", [ent("o", "<z:x/>")], "&o;"),
        ("unbound-attr-prefix", [ent("o", '<x z:a="1"/>')], "&o;"),
        ("undeclare-prefix", [ent("o", '<x xmlns:p=""/>')], "&o;"),
        ("undeclare-default", [ent("o", '<x xmlns=""/>')], "&o;"),
        ("xml-prefix-ok", [ent("o", '<x xml:lang="en"/>')], "&o;"),
        ("xml-prefix-rebind", [ent("o", f'<x xmlns:xml="{U1}"/>')], "&o;"),
        ("xml-prefix-to-xml-uri", [ent("o", '<x xmlns:xml="http://www.w3.org/XML/1998/namespace"/>')], "&o;"),
        ("xmlns-prefix-bind", [ent("o", f'<x xmlns:xmlns="{U1}"/>')], "&o;"),
        ("xmlns-uri-bind", [ent("o", '<x xmlns:p="http://www.w3.org/2000/xmlns/"/>')], "&o;"),
        ("xml-uri-other-prefix", [ent("o", '<x xmlns:p="http://www.w3.org/XML/1998/namespace"/>')], "&o;"),
        ("xmlns-element-prefix", [ent("o", "<xmlns:x/>")], "&o;"),
        ("pi-colon-target", [ent("o", "<?a:b d?>")], "&o;"),
        ("pi-plain-target", [ent("o", "<?ab d?>")], "&o;"),
        ("colon-in-entity-name", [ent("a:b", "x")], "&a:b;"),
        ("colon-in-entity-name-unused", [ent("a:b", "x")], ""),
        ("nested-entity-scope", [ent("o", "<x>&i;</x>"), ent("i", '<y p:a="1" q:a="2"/>')], "&o;"),
        ("nested-entity-declares-scope", [ent("o", f'<x xmlns:p="{U1}" xmlns:q="{U1}">&i;</x>'), ent("i", '<y p:a="1" q:a="2"/>')], "&o;"),
        ("nested-entity-declares-scope-ok", [ent("o", f'<x xmlns:p="{U1}" xmlns:q="{U2}">&i;</x>'), ent("i", '<y p:a="1" q:a="2"/>')], "&o;"),
        ("entity-uri-value", [ent("u", U1), ent("o", '<x xmlns:p="&u;" xmlns:q="&u;" p:a="1" q:a="2"/>')], "&o;"),
        ("entity-uri-value-single", [ent("u", U1), ent("o", '<x xmlns:p="&u;" p:a="1"/>')], "&o;"),
        ("entity-uri-empty", [ent("u", ""), ent("o", '<x xmlns:p="&u;"/>')], "&o;"),
        ("entity-uri-reserved", [ent("u", "http://www.w3.org/2000/xmlns/"), ent("o", '<x xmlns:p="&u;"/>')], "&o;"),
        ("entity-uri-predefined", [ent("o", '<x xmlns:p="a&amp;b" p:a="1"/>')], "&o;"),
        ("duplicate-raw-attr", [ent("o", '<x a="1" a="2"/>')], "&o;"),
        ("prefixed-element-bound-by-self", [ent("o", f'<p:x xmlns:p="{U1}"/>')], "&o;"),
        ("attr-prefix-bound-by-self", [ent("o", f'<x xmlns:p="{U1}" p:a="1"/>')], "&o;"),
        ("empty-default-attr-uri", [ent("o", '<x xmlns:p="urn:q" p:a="1" a="2"/>')], "&o;"),
    ]
    scope_attrs = f' xmlns:p="{U1}" xmlns:q="{U1}"'
    scope_attrs_diff = f' xmlns:p="{U1}" xmlns:q="{U2}"'
    for name, decls, body in cases:
        if name.startswith("colon-in-entity-name"):
            # Expat (namespace mode) rejects the colon in the declared name at the declaration, whatever
            # the entity holds: a forbidden placement (F5), recorded in the report, not a matrix case.
            OBSERVED_OUT_OF_SCOPE.append({"id": f"A5.{name}.rels", "reason": "F5 entity-name token rejected by Expat in namespace mode"})
        else:
            for sname, sattr in [("noscope", ""), ("sameuri", scope_attrs), ("diffuri", scope_attrs_diff)]:
                add(f"A5.{name}.{sname}.rels", "rels", Spec(decls, body, sattr.strip()))
        for role in ("extra", "cext"):
            add(f"A5.{name}.noscope.{role}", role, Spec(decls, body, ""))
    # same expanded name via different prefixes where the second element inherits (rels, A5 x A4)
    for name, decls, body in [("inherit-in-nested-element", [ent("o", '<x p:a="1" q:a="2"/>')], f'<Relationship xmlns:p="{U1}" xmlns:q="{U1}" Id="r1" Type="http://x/y" Target="t">&o;</Relationship>')]:
        add(f"A5.{name}.rels", "rels", Spec(decls, body, ""), note_only=True)
    # attribute-position carry: attribute value of the host carries a reference to a URI
    add("A5.host-xmlns-value-entity.rels", "rels", Spec([ent("u", U1)], "", 'xmlns:p="&u;"'))
    add("A5.host-xmlns-value-entity.extra", "extra", Spec([ent("u", U1)], "", 'xmlns:p="&u;"'))
    add("A5.host-xmlns-value-entity-dup.rels", "rels", Spec([ent("u", U1)], "", 'xmlns:p="&u;" xmlns:q="&u;" p:a="1" q:a="2"'))
    add("A5.host-xmlns-value-entity-empty.rels", "rels", Spec([ent("u", "")], "", 'xmlns:p="&u;"'))
    add("A5.host-xmlns-value-entity-reserved.rels", "rels", Spec([ent("u", "http://www.w3.org/2000/xmlns/")], "", 'xmlns:p="&u;"'))
    add("A5.host-xmlns-value-entity-benign.rels", "rels", Spec([ent("u", U1)], "", 'xmlns:p="&u;" p:a="1"'))
    add("A5.host-xmlns-value-entity-benign.extra", "extra", Spec([ent("u", U1)], "", 'xmlns:p="&u;" p:a="1"'))
    # the two pair controls (literal): {urn:q}a vs {urn:r}a through different prefixes
    add("A5.control.q-vs-r-literal.rels", "rels", Spec([], f'<x xmlns:p="{U1}" xmlns:q="{U2}" p:a="1" q:a="2"/>', ""), kind="control")
    add("A5.control.q-vs-r-entity.rels", "rels", Spec([ent("o", f'<x xmlns:p="{U1}" xmlns:q="{U2}" p:a="1" q:a="2"/>')], "&o;", ""), kind="control")


# ============================================================================= A6
def gen_a6():
    unsafe_tail = [ent("t", "safe"), ent("u", "]]>"), ent("c1", "&c1;"), ent("m", "<a>")]
    # a malformed-XML diagnostic before / after an unsafe reference
    befores = [("mismatched-tag", "<x></y>"), ("unclosed-then", "<x>"), ("cdata-end", "]]>"), ("bad-entity-name", "&;"), ("undeclared", "&nope;")]
    for role in ROLES:
        for blabel, junk in befores:
            for unsafe in ("u", "c1", "m", "t"):
                add(f"A6.diagnostic-before.{blabel}.{unsafe}.{role}", role, Spec(unsafe_tail, f"{junk}&{unsafe};", "", junk=junk if blabel != "undeclared" else ""))
                add(f"A6.diagnostic-after.{blabel}.{unsafe}.{role}", role, Spec(unsafe_tail, f"&{unsafe};{junk}", "", junk=junk if blabel != "undeclared" else ""))
        # earlier Unverified never cleared by a later success
        for first, second in [("u", "t"), ("m", "t"), ("c1", "t"), ("t", "u"), ("t", "t")]:
            add(f"A6.earlier-unverified.{first}-then-{second}.{role}", role, Spec(unsafe_tail, f"&{first};&{second};", ""))
            add(f"A6.earlier-unverified.{first}-then-{second}.attr.{role}", role, Spec(unsafe_tail, "", f'{attr_use(first)} {attr_use(second, "b")}'))
        # the declaration-level loss then a later success
        add(f"A6.declaration-loss-then-success.{role}", role, Spec([ent("p", "100%"), ent("t", "ok")], "&t;", ""))
        add(f"A6.malformed-decl-then-success.{role}", role, Spec([ent("p", "a & b"), ent("t", "ok")], "&t;", ""))
    # budget: a long malformed remainder
    for role in ("extra", "rels"):
        add(f"A6.remainder.many-safe-after-diagnostic.{role}", role, Spec(unsafe_tail, "<x></y>" + "&t;" * 50, "", junk="<x></y>"))
        add(f"A6.remainder.unsafe-late-after-diagnostic.{role}", role, Spec(unsafe_tail, "<x></y>" + "&t;" * 50 + "&u;", "", junk="<x></y>"))
    # two parts: one safe, one unsafe -> package Incomplete
    for safe_role, unsafe_role in [("extra", "rels"), ("rels", "extra"), ("cext", "extra"), ("extra", "cids")]:
        sspec = Spec([ent("t", "safe")], "&t;", "")
        uspec = Spec([ent("u", "]]>")], "&u;", "")
        add_two(f"A6.two-parts.{safe_role}-safe.{unsafe_role}-unsafe", safe_role, sspec, unsafe_role, uspec)
        add_two(f"A6.two-parts.{unsafe_role}-unsafe.{safe_role}-safe-order", unsafe_role, uspec, safe_role, sspec)
        add_two(f"A6.two-parts.both-safe.{safe_role}.{unsafe_role}", safe_role, sspec, unsafe_role, sspec)


def add_two(cid, role_a, spec_a, role_b, spec_b):
    """Two entity-bearing parts in one package. Only extra.xml/rels/cext/cids can coexist."""
    assert cid not in SEEN, cid
    SEEN.add(cid)
    host_a = host_text(role_a, spec_a.doctype(role_a), "", spec_a.content)
    host_b = host_text(role_b, spec_b.doctype(role_b), "", spec_b.content)
    pa, name_a = package(role_a, host_a)
    pb, name_b = package(role_b, host_b)
    parts = dict(pa)
    for k, v in pb.items():
        if k not in parts or k == name_b:
            parts[k] = v
    for k in ("[Content_Types].xml", "word/_rels/document.xml.rels"):
        parts[k] = merge_wrappers(pa[k], pb[k])
    acc_a = oracle(host_a, role_a == "rels")
    acc_b = oracle(host_b, role_b == "rels")
    ra, _ = required(role_a, spec_a, acc_a["accept"])
    rb, _ = required(role_b, spec_b, acc_b["accept"])
    CASES.append({
        "id": cid, "role": role_a + "+" + role_b, "host": name_a + "," + name_b, "parts": parts,
        "expat": {"accept": acc_a["accept"] and acc_b["accept"], "error": None},
        "required": "Pass" if (ra == "Pass" and rb == "Pass") else "Incomplete", "reason": "two-parts", "kind": "matrix",
    })
    if role_a in NOTE_ROLES or role_b in NOTE_ROLES:
        CASES[-1]["note_required"] = CASES[-1]["required"] == "Incomplete"


def merge_wrappers(a, b):
    """Merge the child elements of two Types / Relationships documents."""
    m = re.match(r"(<[^>]*>)(.*)(</\w+>)$", a, re.S)
    n = re.match(r"(<[^>]*>)(.*)(</\w+>)$", b, re.S)
    if not m or not n:
        # self-closing relationships document
        m2 = re.match(r"(<Relationships[^>]*)/>$", a)
        return (m2.group(1) + ">" + (n.group(2) if n else "") + "</Relationships>") if m2 else a
    seen = set()
    out = []
    for piece in re.findall(r"<[^>]*/>", m.group(2) + n.group(2)):
        if piece not in seen:
            seen.add(piece)
            out.append(piece)
    return m.group(1) + "".join(out) + m.group(3)


# ============================================================================= DTD defaults
D_ROLES = ("extra", "cext", "cids", "main", "rels")


def default_attlist(role, name="t", ordinal_marker=None, literal=None, extra=""):
    root = doctype_root(role)
    lit = f"&{name};" if literal is None else literal
    return ("attlist", root, "dd", lit)


def gen_dtd():
    def dd(label, decls_fn, **kw):
        for r in D_ROLES:
            decls = decls_fn(r)
            add(f"A4.dtd-default.{label}.{r}", r, Spec(decls, "", ""), **kw)

    A = default_attlist
    dd_ = dd
    dd_("D1.direct-backward", lambda r: [ent("t", "v"), A(r)])
    dd_("D2.indirect-backward", lambda r: [ent("t", "v"), ent("a", "&t;"), A(r, "a")])
    dd_("D3.direct-forward", lambda r: [A(r), ent("t", "v")])
    dd_("D4.indirect-forward", lambda r: [ent("a", "&t;"), A(r, "a"), ent("t", "v")])
    dd_("D5.closure-split", lambda r: [ent("a", "&t;"), ent("t", "v") if False else ("comment", ""), A(r, "a"), ent("t", "v")])
    dd_("D5.closure-split-earlier-ready", lambda r: [ent("t", "v"), ent("a", "&t;"), ent("z", "&a;"), A(r, "z")])
    dd_("D6.never-occurs-forward", lambda r: [("attlist", "unused", "dd", "&t;"), ent("t", "v")])
    dd_("D6.never-occurs-backward", lambda r: [ent("t", "v"), ("attlist", "unused", "dd", "&t;")])
    root_of = doctype_root
    dd_("D7.fixed-backward", lambda r: [ent("t", "v"), ("attlist_raw", f'<!ATTLIST {root_of(r)} dd CDATA #FIXED "&t;">')])
    dd_("D7.fixed-forward", lambda r: [("attlist_raw", f'<!ATTLIST {root_of(r)} dd CDATA #FIXED "&t;">'), ent("t", "v")])
    dd_("D7.single-quoted-forward", lambda r: [("attlist_raw", f"<!ATTLIST {root_of(r)} dd CDATA '&t;'>"), ent("t", "v")])
    dd_("D7.enumerated-forward", lambda r: [("attlist_raw", f'<!ATTLIST {root_of(r)} dd (v|w) "&t;">'), ent("t", "v")])
    dd_("D7.nmtoken-forward", lambda r: [("attlist_raw", f'<!ATTLIST {root_of(r)} dd NMTOKEN "&t;">'), ent("t", "v")])
    dd_("D7.second-attdef-forward", lambda r: [("attlist_raw", f'<!ATTLIST {root_of(r)} d1 CDATA "x" dd CDATA "&t;">'), ent("t", "v")])
    dd_("D7.second-attdef-backward", lambda r: [ent("t", "v"), ("attlist_raw", f'<!ATTLIST {root_of(r)} d1 CDATA "x" dd CDATA "&t;">')])
    dd_("D7.already-bound-forward", lambda r: [("attlist_raw", f'<!ATTLIST {root_of(r)} dd CDATA "x"><!ATTLIST {root_of(r)} dd CDATA "&t;">'), ent("t", "v")])
    dd_("D7.already-bound-backward", lambda r: [ent("t", "v"), ("attlist_raw", f'<!ATTLIST {root_of(r)} dd CDATA "x"><!ATTLIST {root_of(r)} dd CDATA "&t;">')])
    dd_("D8.unready-then-ready", lambda r: [A(r, "t"), ent("t", "v"), ("attlist", "other", "dd", "&t;")])
    dd_("D8.ready-only", lambda r: [ent("t", "v"), ("attlist", "other", "dd", "&t;")])
    dd_("D8.ready-then-unready", lambda r: [ent("a", "x"), ("attlist", "other", "dd", "&a;"), A(r, "b"), ent("b", "y")])
    for r in D_ROLES:
        add(f"A4.dtd-default.D9.forward-plus-use-site.{r}", r, Spec([A(r), ent("t", "v")], "&t;", ""))
        add(f"A4.dtd-default.D9.backward-plus-use-site.{r}", r, Spec([ent("t", "v"), A(r)], "&t;", ""))
        add(f"A4.dtd-default.D9.forward-plus-use-site-attr.{r}", r, Spec([A(r), ent("t", "v")], "", attr_use("t", "b")))
    # D10: referenced entity is defect-kind
    d10 = {
        "markup": [ent("t", "<a/>")],
        "lt-charref": [ent("t", "&#60;")],
        "self-cycle": [ent("t", "x&t;")],
        "two-cycle": [ent("t", "x&u;"), ent("u", "&t;")],
        "bare-self-alias": [ent("t", "&t;")],
        "bare-two-aliases": [ent("t", "&u;"), ent("u", "&t;")],
        "ndata": [("other", '<!ENTITY t SYSTEM "x" NDATA n>'), ("other", '<!NOTATION n SYSTEM "n">')],
        "external": [("other", '<!ENTITY t SYSTEM "x.ent">')],
        "undeclared": [],
        "text": [ent("t", "x")],
        "close-in-default": [ent("t", "]]>")],
        "amp-ref": [ent("t", "a&amp;b")],
        "num-ref": [ent("t", "a&#65;b")],
    }
    for label, decls in d10.items():
        dd_(f"D10.{label}", lambda r, decls=decls: list(decls) + [A(r)])
    # amplification depth
    for depth in (1, 2, 3, 4, 5, 6, 7):
        for width in (2, 10):
            dd_(f"D10.amplification-w{width}-d{depth}", lambda r, d=depth, w=width: [ent("l0", "x")] + [ent(f"l{i}", f"&l{i-1};" * w) for i in range(1, d + 1)] + [A(r, f"l{d}")])
    # D11: PE reference before the default
    dd_("D11.pe-ref-before-nothing-spliced", lambda r: [("pent", "p", ""), ("peref", "p"), ent("t", "v"), A(r)])
    dd_("D11.pe-ref-before-splicing-entity", lambda r: [("pent", "p", '<!ENTITY t "v">'), ("peref", "p"), A(r)])
    dd_("D11.pe-ref-before-shadowing", lambda r: [ent("t", "v"), ("pent", "p", '<!ENTITY t "w">'), ("peref", "p"), A(r)])
    dd_("D11.pe-ref-after", lambda r: [("pent", "p", ""), ent("t", "v"), A(r), ("peref", "p")])
    # D12
    dd_("D12.pe-ref-after-attlist-forward", lambda r: [A(r), ("pent", "p", ""), ("peref", "p"), ent("t", "v")])
    dd_("D12.pe-declaration-only-backward", lambda r: [ent("t", "v"), ("pent", "p", "x"), A(r)])
    dd_("D12.pe-declaration-before-entity", lambda r: [("pent", "p", "x"), ent("t", "v"), A(r)])
    # D13: external DOCTYPE ID
    for r in D_ROLES:
        add(f"A4.dtd-default.D13.external-id-declared-before.{r}", r, Spec([ent("t", "v"), A(r)], "", "", ext_id='SYSTEM "x.dtd"'))
        add(f"A4.dtd-default.D13.external-id-not-declared.{r}", r, Spec([A(r)], "", "", ext_id='SYSTEM "x.dtd"'))
        add(f"A4.dtd-default.D13.external-id-public.{r}", r, Spec([ent("t", "v"), A(r)], "", "", ext_id='PUBLIC "-//x" "x.dtd"'))
    # D14: predefined names
    dd_("D14.predefined-redeclared-markup", lambda r: [ent("lt", "<b/>"), ("attlist", doctype_root(r), "dd", "&lt;")])
    dd_("D14.predefined-redeclared-nested", lambda r: [ent("lt", "<b/>"), ent("t", "a&lt;b"), A(r)])
    dd_("D14.predefined-plain", lambda r: [("attlist", doctype_root(r), "dd", "&lt;&amp;&gt;&quot;&apos;")])
    dd_("D14.predefined-amp-redeclared", lambda r: [ent("amp", "x"), ("attlist", doctype_root(r), "dd", "&amp;")])
    # D15: multi-reference defaults
    names3 = ["s", "d", "u"]
    for combo in itertools.permutations(names3):
        lit = "".join(f"&{n};" for n in combo)
        label = "-".join(combo)
        dd_(f"D15.all-ready.{label}", lambda r, lit=lit: [ent("s", "x"), ent("d", "y"), ent("u", "z"), ("attlist", doctype_root(r), "dd", lit)])
        dd_(f"D15.unready-last.{label}", lambda r, lit=lit: [ent("s", "x"), ent("d", "y"), ("attlist", doctype_root(r), "dd", lit), ent("u", "z")])
        dd_(f"D15.mixed-two-attlists.{label}", lambda r, c=combo: [ent("s", "x"), ("attlist", doctype_root(r), "d1", f"&{c[0]};&{c[1]};"), ent("d", "y"), ("attlist", doctype_root(r), "d2", f"&{c[2]};"), ent("u", "z")])
    # D16: host malformed diagnostic before the DOCTYPE / default accounting continues
    for r in D_ROLES:
        for label, pre in [("mismatched", "<x></y>"), ("stray-lt", "<")]:
            add(f"A4.dtd-default.D16.diagnostic-in-body.{label}.{r}", r, Spec([A(r), ent("t", "v")], pre, ""))
    # controls
    ctrl = {
        "percent-literal": [("attlist", "ROOT", "dd", "100%")],
        "gt-literal-backward": [ent("t", "x"), ("attlist_raw", '<!ATTLIST ROOT dd CDATA ">&t;">')],
        "gt-literal-forward": [("attlist_raw", '<!ATTLIST ROOT dd CDATA ">&t;">'), ent("t", "x")],
        "predefined-and-charrefs": [("attlist", "ROOT", "dd", "&amp; &#65; &lt; &#60;")],
        "attlist-in-comment": [("comment", ' <!ATTLIST ROOT dd CDATA "&t;"> '), ent("t", "x")],
        "attlist-in-pi": [("pi", 'x <!ATTLIST ROOT dd CDATA "&t;">'), ent("t", "x")],
        "pe-value-with-attlist-text": [("pent", "p", '<!ATTLIST ROOT dd CDATA "&t;">'), ent("t", "x")],
        "no-named-reference": [("attlist", "ROOT", "dd", "plain")],
    }
    for label, decls in ctrl.items():
        for r in D_ROLES:
            fixed = []
            for d in decls:
                if d[0] == "attlist":
                    d = ("attlist", doctype_root(r), d[2], d[3])
                elif d[0] == "attlist_raw":
                    d = ("attlist_raw", d[1].replace("ROOT", doctype_root(r)))
                elif d[0] in ("comment", "pi", "pent"):
                    d = tuple(x.replace("ROOT", doctype_root(r)) if isinstance(x, str) else x for x in d)
                fixed.append(d)
            add(f"A4.dtd-default.control.{label}.{r}", r, Spec(fixed, "", ""), kind="control")
    # A1 x D: every declaration-kind before a default
    kinds = {
        "general": [], "parameter": [("pent", "p", "x")], "external-entity": [("other", '<!ENTITY ex SYSTEM "x.ent">')],
        "notation": [("other", '<!NOTATION n SYSTEM "n">')], "element": [("other", "<!ELEMENT ROOT ANY>")],
        "attlist": [("attlist_raw", "<!ATTLIST ROOT other CDATA 'x'>")], "comment": [("comment", " c ")], "pi": [("pi", "p d")],
        "pe-reference": [("peref", "p")],
    }
    for label, pre in kinds.items():
        for r in D_ROLES:
            pre_fixed = []
            for d in pre:
                if d[0] == "other":
                    d = ("other", d[1].replace("ROOT", doctype_root(r)))
                elif d[0] == "attlist_raw":
                    d = ("attlist_raw", d[1].replace("ROOT", doctype_root(r)))
                pre_fixed.append(d)
            decls = list(pre_fixed)
            if label == "pe-reference":
                decls = [("pent", "p", "")] + decls
            add(f"A4.dtd-default.A1.declkind-{label}-before.{r}", r, Spec(decls + [ent("t", "v"), A(r)], "", ""))
    # D x A2: every replacement production as the referenced replacement
    for name, v in [
        ("chardata", "text"), ("close", "a]]>b"), ("comment", "<!-- c -->"), ("cdata", "<![CDATA[x]]>"), ("pi", "<?p d?>"),
        ("tag", "<a/>"), ("charref-lt", "&#60;"), ("nested-ref-ok", "&n;"), ("quote", "a'b"),
    ]:
        for r in ("extra", "rels", "cext"):
            decls = [ent("n", "k"), ent("t", v), A(r)]
            add(f"A4.dtd-default.A2.{name}.{r}", r, Spec(decls, "", ""))
    # D x A3: graph shapes, all 3-reference orders within one default
    shapes = [ent("s", "x"), ent("d", "]]>"), ent("b", "&s;"), ent("c1", "&c1;"), ent("c2", "&c3;"), ent("c3", "&c2;")]
    for combo in itertools.permutations(["s", "d", "b", "c1"], 3):
        lit = "".join(f"&{n};" for n in combo)
        for r in ("extra", "rels"):
            add(f"A4.dtd-default.A3.order-{'-'.join(combo)}.{r}", r, Spec(shapes + [("attlist", doctype_root(r), "dd", lit)], "", ""))
    for first, second in itertools.permutations(["s", "d", "b", "c1"], 2):
        for r in ("extra", "rels"):
            add(f"A4.dtd-default.A3.two-defaults-{first}-{second}.{r}", r, Spec(shapes + [("attlist", doctype_root(r), "d1", f"&{first};"), ("attlist", doctype_root(r), "d2", f"&{second};")], "", ""))
    # undeclared / unused-entity bare cycle declared but unused
    for r in ("extra", "rels"):
        add(f"A4.dtd-default.A3.unused-cycle.{r}", r, Spec([ent("c1", "&c1;"), ("attlist", doctype_root(r), "dd", "plain")], "", ""), kind="control")
    # Amendment 6 neighbours: the same cycles in content and an explicit attribute must not move
    for label, decls in [("bare-self-alias", [ent("t", "&t;")]), ("bare-two-aliases", [ent("t", "&u;"), ent("u", "&t;")])]:
        for r in D_ROLES:
            add(f"A4.content.{label}.{r}", r, Spec(decls, "&t;", ""), kind="control")
            add(f"A4.attribute.{label}.{r}", r, Spec(decls, "", attr_use("t")), kind="control")
        for r in D_ROLES:
            add(f"A4.dtd-default.D10.{label}-with-use-site.{r}", r, Spec(decls + [("attlist", doctype_root(r), "dd", "&t;")], "&t;", ""))
    # Amendment 6: CycleOnlyAlias converts to Recursive only for a default; a real cycle stays Recursive
    for r in D_ROLES:
        add(f"A4.dtd-default.D10.cycle-with-text-and-bare-member.{r}", r, Spec([ent("t", "&u;"), ent("u", "x&t;"), ("attlist", doctype_root(r), "dd", "&t;")], "", ""))


# ============================================================================= main
def build():
    gen_a1()
    gen_a2()
    gen_a3()
    gen_a4()
    gen_a5()
    gen_a6()
    gen_dtd()


def fix_requirements():
    """Roles whose requirement differs from the generic model.

    cext/cids/main: the DOCTYPE error masks the verdict, so the golden asserts the coverage note instead.
    """
    for c in CASES:
        if c["role"] in NOTE_ROLES or c.get("note_only") or (c["role"] == "rels" and c.get("ext")):
            c["note_required"] = c["required"] == "Incomplete"


def main():
    if expat.EXPAT_VERSION != EXPECTED_EXPAT:
        print("warning: Expat is", expat.EXPAT_VERSION, "golden was generated with", EXPECTED_EXPAT, file=sys.stderr)
    build()
    fix_requirements()
    with open(HERE / "golden.jsonl", "w") as f:
        f.write(json.dumps({"meta": {"expat": expat.EXPAT_VERSION, "python": sys.version.split()[0], "cases": len(CASES)}}) + "\n")
        for c in CASES:
            f.write(json.dumps(c, sort_keys=True) + "\n")
    groups = {}
    for c in CASES:
        groups.setdefault(".".join(c["id"].split(".")[:2]), 0)
        groups[".".join(c["id"].split(".")[:2])] += 1
    with open(HERE / "groups.json", "w") as f:
        json.dump(groups, f, indent=1, sort_keys=True)
    write_rust_ids(sorted(groups))
    print(len(CASES), "cases;", len(groups), "groups; expat", expat.EXPAT_VERSION)


def rust_name(group):
    return re.sub(r"[^a-z0-9]+", "_", group.lower()).strip("_")


def write_rust_ids(groups):
    out = ["// @generated by tests/entity_coverage/generate.py: one test per matrix group.", "// Each test id is the `A<axis>.<class>` prefix of the golden case ids it runs.", ""]
    for g in groups:
        out.append(f'#[test]\nfn {rust_name(g)}() {{\n    run_group("{g}");\n}}\n')
    (HERE.parent / "it" / "entity_coverage_golden_ids.rs").write_text("\n".join(out))


if __name__ == "__main__":
    main()
