//! Entity-expansion coverage (#10832 redesign).
//!
//! Coverage is a monotone property decided in exactly one function, [`EntityTable::verify`], by
//! parsing the replacement text rather than pattern-classifying it. Part scanners and the
//! relationships reader call `verify` for every reference and fold the results with a join
//! ([`CoverageFold`]); nothing downstream can raise coverage.
//!
//! * Stage A (`EntityTable::from_internal_subset`): the internal subset is delimited with a
//!   quote-aware scanner, every item is numbered, every general entity value is tokenized as
//!   `([^%&"'] | PEReference | Reference)*` (XML 1.0 §4.3.2, §2.8) and its character references are
//!   decoded (§4.5).
//! * Stage B (`tokenize_content`, `check_attribute_text`): the single place that decides which
//!   references are active in a replacement text: CharData and attribute values only.
//! * Stage C (`EntityTable::verify`): the inclusion walk (§4.4) with cycle detection, a memo keyed
//!   `(entity, UseContext)` and, for relationships markup, the namespace-expanded name checks run
//!   in the actual inclusion scope (Namespaces in XML §§3, 6.3, 7).

use quick_xml::name::{NamespaceResolver, QName, ResolveResult};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Deepest chain of nested entity inclusions the walk will verify (the existing replacement
/// expansion depth limit).
pub(crate) const MAX_INCLUSION_DEPTH: usize = 4;
/// Hard bound on alias-only inclusion frames (they carry no text, so only cycle detection needs them).
pub(crate) const MAX_ALIAS_DEPTH: usize = 64;
/// Largest expansion, in characters, the verifier models. Far below Expat's amplification
/// threshold, so a Pass never rests on an expansion Expat's protection could reject.
pub(crate) const MAX_EXPANSION: u64 = 1 << 20;
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

pub(crate) fn is_predefined(name: &str) -> bool {
    matches!(name, "lt" | "gt" | "amp" | "quot" | "apos")
}

/// Where a reference occurs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum UseContext {
    Content,
    AttributeValue,
}

/// Why coverage could not be established.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    RawPercent,
    MalformedDecl,
    BadText,
    BadMarkup,
    Recursive,
    Undeclared,
    UnresolvedSubset,
    Budget,
    Depth,
    Namespace,
    DtdDefaultTainted,
    DtdDefaultNotYetDeclared,
    Unmodelled,
    Remainder,
}

/// Result of verifying a reference or declaration.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coverage {
    /// Expat accepts the expansion. `facts_ok` says whether fact collectors that do not expand
    /// the reference lose nothing by skipping it.
    Verified {
        facts_ok: bool,
    },
    Unverified(Reason),
    /// A cycle whose members have no replacement text of their own.
    CycleOnlyAlias,
}

impl Coverage {
    pub(crate) const OK: Coverage = Coverage::Verified { facts_ok: true };

    pub(crate) fn facts_ok(self) -> bool {
        self == Coverage::OK
    }

    /// Verified, with or without readable facts.
    pub(crate) fn is_verified(self) -> bool {
        self == Coverage::OK || self == Coverage::Verified { facts_ok: false }
    }

    pub(crate) fn is_unverified(self) -> bool {
        self.reason().is_some()
    }

    pub(crate) fn reason(self) -> Option<Reason> {
        if let Coverage::Unverified(r) = self { Some(r) } else { None }
    }

    /// The join of two results: `Verified < CycleOnlyAlias < Unverified`.
    pub(crate) fn join(self, other: Coverage) -> Coverage {
        match (self, other) {
            // A recursion is always the reported reason, so the diagnostic does not depend on order.
            (Coverage::Unverified(Reason::Recursive), _) | (_, Coverage::Unverified(Reason::Recursive)) => Coverage::Unverified(Reason::Recursive),
            (Coverage::Unverified(r), _) | (_, Coverage::Unverified(r)) => Coverage::Unverified(r),
            (Coverage::CycleOnlyAlias, _) | (_, Coverage::CycleOnlyAlias) => Coverage::CycleOnlyAlias,
            _ => Coverage::Verified { facts_ok: self.facts_ok() && other.facts_ok() },
        }
    }
}

/// Caps for stage A and the walk.

#[derive(Clone, Copy)]
pub(crate) struct Caps {
    /// Maximum number of general entity declarations.
    pub decls: usize,
    /// Work units (replacement bytes tokenized plus inclusion edges walked) per part.
    pub work: usize,
}

#[derive(Clone)]
struct Decl {
    ordinal: usize,
    /// Decoded replacement text, or the stage A verdict for the literal.
    value: Result<String, Reason>,
    /// The literal as written contains a `&` (attribute readers see the unexpanded text).
    raw_amp: bool,
    /// The literal as written is exactly one `&Name;` (a reference reached through a decoded
    /// character reference is replacement text of its own, not an alias).
    bare_literal: bool,
    /// Declared while the subset was still fully resolvable (the use-site rule).
    retained: bool,
}

struct DefaultUse {
    ordinal: usize,
    name: String,
}

/// Stage B result for one `(entity, context)`.
struct Node {
    own: Result<(), Reason>,
    /// Active references with their use context.
    edges: Vec<(String, UseContext)>,
    has_tag: bool,
    has_pi: bool,
    /// The replacement text is exactly one reference.
    bare: Option<String>,
    own_len: u64,
    /// The literal text contains any `&`.
    has_amp: bool,
}

#[derive(Clone, Copy)]
struct Memo {
    cov: Coverage,
    /// Largest declaration ordinal in the closure; `usize::MAX` if anything is undeclared.
    ready_at: usize,
    /// Every entity in the closure was declared while the subset was fully resolvable.
    retained: bool,
    /// Subtree contains tags or processing instructions (needs the namespace check).
    markup: bool,
    size: u64,
}

/// Namespace scope for relationships markup. `None` resolver and `rels == false` disables the
/// namespace stage.
#[derive(Clone, Copy)]
pub(crate) struct NsScope<'a> {
    resolver: Option<&'a NamespaceResolver>,
    rels: bool,
}

impl<'a> NsScope<'a> {
    pub(crate) fn none() -> Self {
        NsScope { resolver: None, rels: false }
    }

    pub(crate) fn rels(resolver: &'a NamespaceResolver) -> Self {
        NsScope { resolver: Some(resolver), rels: true }
    }

    fn lookup(&self, prefix: &str) -> Option<String> {
        observation_contract! {
            rules: "-";
            collections: "access.prefix*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        if prefix == "xml" {
            return Some(XML_NS.to_string());
        }
        let probe = format!("{prefix}:x");
        match self.resolver?.resolve_prefix(QName(probe.as_bytes()).prefix(), false) {
            ResolveResult::Bound(ns) => Some(String::from_utf8_lossy(ns.as_ref()).into_owned()),
            _ => None,
        }
    }
}

pub(crate) struct EntityTable {
    decls: HashMap<String, Decl>,
    /// General entity names retained for use sites (the pre-redesign `set`).
    retained_set: HashSet<String>,
    /// Retained raw literal replacement texts (the pre-redesign `decl_texts`).
    raw_texts: BTreeMap<String, String>,
    /// The use-site view of the subset is not fully resolvable.
    unresolved: bool,
    external: bool,
    incomplete_reason: Option<&'static str>,
    decl_loss: Option<Reason>,
    raw_percent: bool,
    default_uses: Vec<DefaultUse>,
    /// Smallest ordinal of a taint item, `usize::MAX` if none.
    taint_at: usize,
    /// The subset could not be delimited to its end.
    aborted: bool,
    overflow: bool,
    work: Cell<usize>,
    nodes: RefCell<HashMap<(String, UseContext), std::rc::Rc<Node>>>,
    memo: RefCell<HashMap<(String, UseContext), Memo>>,
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn find_decl_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn has_unquoted_keyword(text: &str, keyword: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut token = String::new();
    for ch in text.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            if token == keyword {
                return true;
            }
            token.clear();
            quote = Some(ch);
        } else if ch.is_ascii_whitespace() {
            if token == keyword {
                return true;
            }
            token.clear();
        } else {
            token.push(ch);
        }
    }
    quote.is_none() && token == keyword
}

fn split_quoted_literal(text: &str) -> Option<(&str, &str)> {
    let (quote, rest) = if let Some(rest) = text.strip_prefix('"') { ('"', rest) } else { ('\'', text.strip_prefix('\'')?) };
    rest.split_once(quote)
}

/// The name and quoted literal of an internal entity declaration tail (`name "value"`).
fn internal_entity_literal(tail: &str) -> Option<(&str, &str)> {
    let (name, value) = tail.split_once(is_space)?;
    let (literal, trailing) = split_quoted_literal(value.trim_start_matches(is_space))?;
    (!name.is_empty() && trailing.trim_matches(is_space).is_empty()).then_some((name, literal))
}

/// Stage A: tokenize an EntityValue literal and decode its character references (§4.5).
fn decode_entity_value(literal: &str) -> Result<String, Reason> {
    let mut out = String::with_capacity(literal.len());
    let mut rest = literal;
    while let Some(at) = rest.find(['%', '&']) {
        out.push_str(&rest[..at]);
        if rest.as_bytes()[at] == b'%' {
            return Err(Reason::RawPercent);
        }
        let tail = &rest[at + 1..];
        let Some(end) = tail.find(';') else { return Err(Reason::MalformedDecl) };
        let body = &tail[..end];
        if let Some(num) = body.strip_prefix('#') {
            let ch = crate::xml::decode_char_ref(num).ok_or(Reason::MalformedDecl)?;
            out.push(ch);
        } else if craft_xml::is_name(body) {
            out.push('&');
            out.push_str(body);
            out.push(';');
        } else {
            return Err(Reason::MalformedDecl);
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    if out.chars().all(craft_xml::is_xml_char) { Ok(out) } else { Err(Reason::MalformedDecl) }
}

/// `&Name;` references (not predefined) inside every quoted literal of an ATTLIST declaration.
fn default_references(decl: &str, ordinal: usize, out: &mut Vec<DefaultUse>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let mut quote: Option<char> = None;
    let mut literal_start = 0;
    for (i, ch) in decl.char_indices() {
        match quote {
            Some(q) if ch == q => {
                let literal = &decl[literal_start..i];
                let mut rest = literal;
                while let Some(at) = rest.find('&') {
                    let tail = &rest[at + 1..];
                    if let Some(end) = tail.find(';') {
                        let name = &tail[..end];
                        if craft_xml::is_name(name) && !is_predefined(name) {
                            out.push(DefaultUse { ordinal, name: name.to_string() });
                        }
                    }
                    rest = tail;
                }
                quote = None;
            }
            Some(_) => {}
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                literal_start = i + 1;
            }
            None => {}
        }
    }
}

impl EntityTable {
    /// Stage A over a DOCTYPE declaration's bytes (everything between `<!DOCTYPE` and `>`).
    pub(crate) fn from_internal_subset(raw: &[u8], caps: Caps) -> EntityTable {
        observation_contract! {
            rules: "-";
            collections: "field.decls*5,field.default_uses*1,field.raw_texts*1,field.retained_set*2,type.BTreeMap*1,type.HashMap*3,type.HashSet*1,type.Vec*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        let mut table = EntityTable {
            decls: HashMap::new(),
            retained_set: HashSet::new(),
            raw_texts: BTreeMap::new(),
            unresolved: false,
            external: false,
            incomplete_reason: None,
            decl_loss: None,
            raw_percent: false,
            default_uses: Vec::new(),
            taint_at: usize::MAX,
            aborted: false,
            overflow: false,
            work: Cell::new(caps.work),
            nodes: RefCell::new(HashMap::new()),
            memo: RefCell::new(HashMap::new()),
        };
        let text = String::from_utf8_lossy(raw);
        let bytes = text.as_bytes();
        let mut quote: Option<u8> = None;
        let mut open_bracket = None;
        let mut i = 0;
        while let Some(&b) = bytes.get(i) {
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'[' {
                open_bracket = Some(i);
                break;
            }
            i += 1;
        }
        let header = open_bracket.and_then(|idx| text.get(..idx)).unwrap_or(text.as_ref());
        let external = quote.is_some() || has_unquoted_keyword(header, "SYSTEM") || has_unquoted_keyword(header, "PUBLIC");
        table.external = external;
        if external && open_bracket.is_none() {
            table.unresolved = true;
            table.incomplete_reason = Some("external DOCTYPE subset");
            return table;
        }
        let Some(open) = open_bracket else { return table };
        let Some(close) = text.rfind(']').filter(|&c| c > open) else {
            table.unresolved = true;
            table.aborted = true;
            table.incomplete_reason = Some("unterminated DOCTYPE internal subset");
            return table;
        };
        let subset = text.get(open + 1..close).unwrap_or_default();
        let sb = subset.as_bytes();
        let mut unresolved = external;
        let mut ordinal = 0usize;
        let mut pos = 0;
        let taint = |ordinal: usize, table: &mut EntityTable| table.taint_at = table.taint_at.min(ordinal);
        while let Some(&b) = sb.get(pos) {
            if b.is_ascii_whitespace() {
                pos += 1;
                continue;
            }
            if sb.get(pos..pos + 4) == Some(b"<!--") {
                let Some(rel_end) = subset.get(pos + 4..).and_then(|s| s.find("-->")) else {
                    unresolved = true;
                    table.aborted = true;
                    taint(ordinal + 1, &mut table);
                    break;
                };
                pos += 4 + rel_end + 3;
                continue;
            }
            if sb.get(pos..pos + 2) == Some(b"<?") {
                let Some(rel_end) = subset.get(pos + 2..).and_then(|s| s.find("?>")) else {
                    unresolved = true;
                    table.aborted = true;
                    taint(ordinal + 1, &mut table);
                    break;
                };
                pos += 2 + rel_end + 2;
                continue;
            }
            if sb.get(pos..pos + 3) == Some(b"<![") {
                // A conditional section: not modelled.
                unresolved = true;
                table.aborted = true;
                taint(ordinal + 1, &mut table);
                break;
            }
            if sb.get(pos..pos + 2) == Some(b"<!") {
                ordinal += 1;
                let Some(decl_end) = find_decl_end(sb, pos + 2) else {
                    unresolved = true;
                    table.aborted = true;
                    taint(ordinal, &mut table);
                    break;
                };
                let decl = subset.get(pos + 2..decl_end).unwrap_or_default();
                let keyword_rest = |kw: &str| decl.strip_prefix(kw).filter(|rest| rest.starts_with(|c: char| c.is_ascii_whitespace()));
                if let Some(rest) = keyword_rest("ENTITY") {
                    let tail = rest.trim_start_matches(is_space);
                    if let Some(param) = tail.strip_prefix('%') {
                        // A parameter entity: never a general entity. Its literal still obeys §4.3.2.
                        unresolved = true;
                        if let Some((_, literal)) = internal_entity_literal(param.trim_start_matches(is_space))
                            && literal.find('%').is_some()
                        {
                            table.raw_percent = true;
                            table.decl_loss = Some(Reason::RawPercent);
                        }
                    } else if let Some((name, literal)) = internal_entity_literal(tail) {
                        let value = decode_entity_value(literal);
                        let invalid_value = literal.find('%').is_some();
                        if invalid_value {
                            table.raw_percent = true;
                        }
                        if let Err(reason) = &value {
                            table.decl_loss = Some(table.decl_loss.unwrap_or(*reason));
                        }
                        let over_cap = table.decls.len() >= caps.decls;
                        unresolved |= invalid_value || table.retained_set.len() >= caps.decls;
                        if over_cap {
                            table.overflow = true;
                        } else if !table.decls.get(name).is_some_and(|_| true) {
                            let retained = !unresolved;
                            table.decls.insert(
                                name.to_string(),
                                Decl {
                                    ordinal,
                                    value,
                                    raw_amp: literal.find('&').is_some(),
                                    bare_literal: is_single_named_reference(literal),
                                    retained,
                                },
                            );
                        }
                        if !unresolved {
                            table.retained_set.insert(name.to_string());
                            table.raw_texts.entry(name.to_string()).or_insert_with(|| literal.to_string());
                        }
                    } else {
                        unresolved = true;
                    }
                } else if keyword_rest("ATTLIST").is_some() {
                    unresolved = true;
                    default_references(decl, ordinal, &mut table.default_uses);
                } else {
                    // ELEMENT, NOTATION and anything else: delimited, numbered, not modelled.
                    unresolved = true;
                }
                pos = decl_end + 1;
                continue;
            }
            // A parameter reference between declarations: its splice is not modelled.
            if let Some(tail) = subset.get(pos..).and_then(|tail| tail.strip_prefix('%'))
                && let Some(end) = tail.find(|c: char| is_space(c) || matches!(c, '<' | '%' | ';'))
                && tail.as_bytes().get(end) == Some(&b';')
                && craft_xml::is_name(&tail[..end])
            {
                ordinal += 1;
                unresolved = true;
                taint(ordinal, &mut table);
                pos += end + 2;
                continue;
            }
            unresolved = true;
            table.aborted = true;
            taint(ordinal + 1, &mut table);
            break;
        }
        table.unresolved = unresolved;
        if unresolved {
            table.incomplete_reason = Some(if external { "external DOCTYPE subset" } else { "unresolvable DOCTYPE subset" });
        }
        table
    }

    /// Whether the subset's general entities are fully resolvable for use sites.
    pub(crate) fn is_complete(&self) -> bool {
        !self.unresolved
    }

    pub(crate) fn incomplete_reason(&self) -> Option<&'static str> {
        self.incomplete_reason
    }

    pub(crate) fn raw_percent(&self) -> bool {
        self.raw_percent
    }

    pub(crate) fn retained_names(&self) -> &HashSet<String> {
        observation_contract! {
            rules: "-";
            collections: "field.retained_set*1,type.HashSet*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        &self.retained_set
    }

    pub(crate) fn raw_texts(&self) -> &BTreeMap<String, String> {
        observation_contract! {
            rules: "-";
            collections: "field.raw_texts*1,type.BTreeMap*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        &self.raw_texts
    }

    /// The use-site view: this name was declared while the subset was fully resolvable.
    pub(crate) fn is_retained(&self, name: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.retained_set*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        self.retained_set.get(name).is_some_and(|_| true)
    }

    /// Whether a name is declared anywhere in the delimited subset.
    pub(crate) fn is_declared(&self, name: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.decls*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        self.decls.get(name).is_some_and(|_| true)
    }

    /// Declaration-level coverage: raw `%` and malformed literals count even when unused (§4.3.2).
    pub(crate) fn declaration_coverage(&self) -> Coverage {
        if self.raw_percent {
            Coverage::Unverified(Reason::RawPercent)
        } else if let Some(reason) = self.decl_loss {
            Coverage::Unverified(reason)
        } else if self.overflow {
            Coverage::Unverified(Reason::Budget)
        } else {
            Coverage::OK
        }
    }

    fn spend(&self, units: usize) -> bool {
        let left = self.work.get();
        if left < units {
            self.work.set(0);
            return false;
        }
        self.work.set(left - units);
        true
    }

    fn node(&self, name: &str, ctx: UseContext) -> Option<std::rc::Rc<Node>> {
        observation_contract! {
            rules: "-";
            collections: "field.decls*1,field.nodes*2,type.Vec*2";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        if let Some(n) = self.nodes.borrow().get(&(name.to_string(), ctx)) {
            return Some(n.clone());
        }
        let decl = self.decls.get(name)?;
        let node = match &decl.value {
            Err(reason) => Node { own: Err(*reason), edges: Vec::new(), has_tag: false, has_pi: false, bare: None, own_len: 0, has_amp: false },
            Ok(text) => {
                if !self.spend(text.len()) {
                    Node { own: Err(Reason::Budget), edges: Vec::new(), has_tag: false, has_pi: false, bare: None, own_len: 0, has_amp: false }
                } else {
                    let mut n = analyze_text(text, ctx);
                    n.has_amp = decl.raw_amp;
                    if !decl.bare_literal {
                        n.bare = None;
                    }
                    n
                }
            }
        };
        let node = std::rc::Rc::new(node);
        // A node cut short by the budget is not cached: another entity may need the work.
        if node.own != Err(Reason::Budget) {
            self.nodes.borrow_mut().insert((name.to_string(), ctx), node.clone());
        }
        Some(node)
    }

    /// Stages B and C: whether Expat accepts the document with `name` expanded in `ctx`.
    pub(crate) fn verify(&self, name: &str, ctx: UseContext, scope: &NsScope<'_>) -> Coverage {
        observation_contract! {
            rules: "-";
            collections: "field.rels*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        if is_predefined(name) {
            return Coverage::OK;
        }
        let memo = self.entry(name, ctx);
        let mut cov = memo.cov;
        if !memo.retained && (cov.is_verified() || cov == Coverage::CycleOnlyAlias) {
            cov = Coverage::Unverified(Reason::UnresolvedSubset);
        }
        if scope.rels
            && memo.markup
            && cov.is_verified()
            && let Err(reason) = self.namespace_check(name, ctx, scope)
        {
            cov = Coverage::Unverified(reason);
        }
        cov
    }

    fn entry(&self, name: &str, ctx: UseContext) -> Memo {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        let mut stack = Vec::new();
        let (memo, _) = self.walk(name, ctx, &mut stack);
        memo
    }

    /// The memoized inclusion walk. Returns the result and whether it is final (not cut short by
    /// the depth limit or the work budget), only final results are cached.
    fn walk(&self, name: &str, ctx: UseContext, stack: &mut Vec<(String, bool)>) -> (Memo, bool) {
        observation_contract! {
            rules: "-";
            collections: "field.decls*1,field.edges*1,field.memo*2,type.Vec*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        if let Some(m) = self.memo.borrow().get(&(name.to_string(), ctx)) {
            return (*m, true);
        }
        let key = (name.to_string(), ctx);
        let undeclared = Memo { cov: Coverage::Unverified(Reason::Undeclared), ready_at: usize::MAX, retained: false, markup: false, size: 0 };
        let Some(decl) = self.decls.get(name) else { return (undeclared, true) };
        if let Some(at) = stack.iter().position(|(n, _)| n == name) {
            // A cycle: every member lacking replacement text of its own makes it a bare alias cycle.
            let bare_only = stack[at..].iter().all(|(_, bare)| *bare);
            let cov = if bare_only { Coverage::CycleOnlyAlias } else { Coverage::Unverified(Reason::Recursive) };
            return (Memo { cov, ready_at: 0, retained: true, markup: false, size: 0 }, true);
        }
        let Some(node) = self.node(name, ctx) else { return (undeclared, true) };
        // The depth limit does not apply to alias-only members (no replacement text of their own):
        // they add no text, so a long bare chain can still close into a cycle and be recognised.
        let alias_only = node.bare.is_some() && node.own.is_ok();
        if stack.len() > MAX_INCLUSION_DEPTH && !(alias_only && stack.len() <= MAX_ALIAS_DEPTH) {
            return (
                Memo { cov: Coverage::Unverified(Reason::Depth), ready_at: decl.ordinal, retained: decl.retained, markup: false, size: 0 },
                false,
            );
        }
        stack.push((name.to_string(), node.bare.is_some() && node.own.is_ok()));
        let mut cov = match node.own {
            Ok(()) => Coverage::Verified { facts_ok: self.own_facts_ok(&node, ctx) },
            Err(reason) => Coverage::Unverified(reason),
        };
        let mut ready_at = decl.ordinal;
        let mut retained = decl.retained;
        let mut markup = node.has_tag || node.has_pi;
        let mut size = node.own_len;
        let mut final_result = node.own != Err(Reason::Budget);
        for (child, child_ctx) in &node.edges {
            if !self.spend(1) {
                cov = cov.join(Coverage::Unverified(Reason::Budget));
                final_result = false;
                break;
            }
            let (m, fin) = self.walk(child, *child_ctx, stack);
            final_result &= fin;
            cov = cov.join(m.cov);
            ready_at = ready_at.max(m.ready_at);
            retained &= m.retained;
            markup |= m.markup;
            size = size.saturating_add(m.size);
        }
        stack.pop();
        if size > MAX_EXPANSION && !matches!(cov, Coverage::Unverified(_)) {
            cov = Coverage::Unverified(Reason::Budget);
        }
        let memo = Memo { cov, ready_at, retained, markup, size };
        // Results computed inside an open cycle depend on where the walk entered, so only the
        // outermost frame of a cycle is cached.
        if final_result && stack.is_empty() {
            self.memo.borrow_mut().insert(key, memo);
        }
        (memo, final_result)
    }

    fn own_facts_ok(&self, node: &Node, ctx: UseContext) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.edges*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        match ctx {
            // Fact collectors do not expand references: only literal text is invisible-safe.
            UseContext::Content => !node.has_tag && node.edges.is_empty(),
            UseContext::AttributeValue => !node.has_amp,
        }
    }

    /// Stage C for relationships markup: names in the actual inclusion scope.
    fn namespace_check(&self, name: &str, ctx: UseContext, scope: &NsScope<'_>) -> Result<(), Reason> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*6";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        let mut frames: Vec<Vec<(String, String)>> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let mut path = Vec::new();
        self.ns_walk(name, ctx, scope, &mut frames, &mut open, &mut path)
    }

    fn ns_walk(
        &self,
        name: &str,
        ctx: UseContext,
        scope: &NsScope<'_>,
        frames: &mut Vec<Vec<(String, String)>>,
        open: &mut Vec<usize>,
        path: &mut Vec<String>,
    ) -> Result<(), Reason> {
        observation_contract! {
            rules: "-";
            collections: "field.attrs*1,field.decls*1,type.Vec*5";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        if path.iter().any(|p| p == name) || path.len() > MAX_INCLUSION_DEPTH + 1 {
            return Err(Reason::Recursive);
        }
        let Some(decl) = self.decls.get(name) else { return Err(Reason::Undeclared) };
        let Ok(text) = &decl.value else { return Err(Reason::MalformedDecl) };
        if !self.spend(text.len()) {
            return Err(Reason::Budget);
        }
        path.push(name.to_string());
        let base = frames.len();
        let mut events = Vec::new();
        let result = tokenize_content(text, &mut |ev, _| {
            events.push(ev);
            Ok(())
        });
        if let Err(reason) = result {
            path.pop();
            return Err(reason);
        }
        let mut outcome = Ok(());
        for ev in events {
            let step = match ev {
                Event::Ref(child, c) => self.ns_walk(&child, c, scope, frames, open, path),
                Event::STag(tag) => {
                    let r = ns_start_tag(&tag.name, &tag.attrs, scope, frames);
                    if r.is_ok() && tag.empty {
                        frames.pop();
                    } else if r.is_ok() {
                        open.push(frames.len());
                    }
                    r
                }
                Event::ETag => {
                    open.pop();
                    frames.pop();
                    Ok(())
                }
                Event::Pi(target) => {
                    if target.find(':').is_some() {
                        Err(Reason::Namespace)
                    } else {
                        Ok(())
                    }
                }
                Event::Other => Ok(()),
            };
            if step.is_err() {
                outcome = step;
                break;
            }
        }
        frames.truncate(base.max(frames.len().min(base)));
        path.pop();
        let _ = ctx;
        outcome
    }

    /// Whether any default in an ATTLIST of the subset consumed a reference (for tests).
    #[cfg(test)]
    pub(crate) fn default_use_count(&self) -> usize {
        observation_contract! {
            rules: "-";
            collections: "field.default_uses*1";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        self.default_uses.len()
    }

    /// The join over every reference consumed by an ATTLIST default (Amendment 4 §2.4, Amendment 6).
    pub(crate) fn dtd_use_coverage(&self) -> Coverage {
        observation_contract! {
            rules: "-";
            collections: "field.default_uses*2";
            scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
            package_loss: "independent";
        }

        let mut total = Coverage::OK;
        if self.default_uses.is_empty() {
            return total;
        }
        if self.external || self.aborted && self.taint_at == usize::MAX {
            return Coverage::Unverified(Reason::Unmodelled);
        }
        let scope = NsScope::none();
        for use_ in &self.default_uses {
            let result = if use_.ordinal > self.taint_at {
                Coverage::Unverified(Reason::DtdDefaultTainted)
            } else {
                let memo = self.entry(&use_.name, UseContext::AttributeValue);
                if memo.ready_at >= use_.ordinal {
                    Coverage::Unverified(Reason::DtdDefaultNotYetDeclared)
                } else {
                    // `verify` ignores retention; defaults are governed by declaration order.
                    match memo.cov {
                        Coverage::CycleOnlyAlias => Coverage::Unverified(Reason::Recursive),
                        other => other,
                    }
                }
            };
            let _ = &scope;
            total = total.join(result);
        }
        // A taint item before a later ATTLIST also covers defaults the reader never reached.
        if self.aborted {
            total = total.join(Coverage::Unverified(Reason::DtdDefaultTainted));
        }
        total
    }
}

/// A start or empty-element tag.
struct TagInfo {
    name: String,
    attrs: Vec<(String, String)>,
    empty: bool,
}

/// Stage B events.
enum Event {
    Ref(String, UseContext),
    STag(TagInfo),
    ETag,
    Pi(String),
    Other,
}

fn all_xml_chars(s: &str) -> bool {
    s.chars().all(craft_xml::is_xml_char)
}

/// Check a `&...;` reference at the start of `s`; returns its body and byte length.
fn reference_at(s: &str) -> Result<(&str, usize), Reason> {
    let tail = s.strip_prefix('&').ok_or(Reason::BadText)?;
    let end = tail.find(';').ok_or(Reason::BadText)?;
    let body = &tail[..end];
    if let Some(num) = body.strip_prefix('#') {
        crate::xml::decode_char_ref(num).ok_or(Reason::BadText)?;
    } else if !craft_xml::is_name(body) {
        return Err(Reason::BadText);
    }
    Ok((body, end + 2))
}

/// Stage B for attribute-value use: the replacement is literal text with active references.
fn analyze_attribute_text(text: &str) -> Node {
    observation_contract! {
        rules: "-";
        collections: "field.edges*1,type.Vec*1";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let mut node = Node {
        own: Ok(()),
        edges: Vec::new(),
        has_tag: false,
        has_pi: false,
        bare: None,
        own_len: text.len() as u64,
        has_amp: text.find('&').is_some(),
    };
    let mut rest = text;
    let mut bad = None;
    while let Some(at) = rest.find(['<', '&']) {
        if rest.as_bytes()[at] == b'<' {
            bad.get_or_insert(Reason::BadMarkup);
            rest = &rest[at + 1..];
            continue;
        }
        match reference_at(&rest[at..]) {
            Ok((body, len)) => {
                if !body.starts_with('#') && !is_predefined(body) {
                    node.edges.push((body.to_string(), UseContext::AttributeValue));
                }
                rest = &rest[at + len..];
            }
            Err(r) => {
                bad = Some(r);
                break;
            }
        }
    }
    if bad.is_none() && !all_xml_chars(text) {
        bad = Some(Reason::BadText);
    }
    if let Some(r) = bad {
        node.own = Err(r);
    }
    node.bare = single_reference(text, &node);
    node
}

fn single_reference(text: &str, node: &Node) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "field.edges*3";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    (node.edges.len() == 1 && text.len() == node.edges[0].0.len() + 2 && text.starts_with('&')).then(|| node.edges[0].0.clone())
}

fn analyze_text(text: &str, ctx: UseContext) -> Node {
    observation_contract! {
        rules: "-";
        collections: "field.attrs*1,field.edges*2,type.Vec*1";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    if ctx == UseContext::AttributeValue {
        return analyze_attribute_text(text);
    }
    let mut node = Node {
        own: Ok(()),
        edges: Vec::new(),
        has_tag: false,
        has_pi: false,
        bare: None,
        own_len: text.len() as u64,
        has_amp: text.find('&').is_some(),
    };
    let result = tokenize_content(text, &mut |ev, _| {
        match ev {
            Event::Ref(name, c) => node.edges.push((name, c)),
            Event::STag(tag) => {
                node.has_tag = true;
                for (_, value) in &tag.attrs {
                    collect_attribute_refs(value, &mut node.edges);
                }
            }
            Event::ETag => node.has_tag = true,
            Event::Pi(_) => node.has_pi = true,
            Event::Other => {}
        }
        Ok(())
    });
    if let Err(r) = result {
        node.own = Err(r);
    }
    node.bare = single_reference(text, &node);
    node
}

fn collect_attribute_refs(value: &str, edges: &mut Vec<(String, UseContext)>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let mut rest = value;
    while let Some(at) = rest.find('&') {
        if let Ok((body, len)) = reference_at(&rest[at..]) {
            if !body.starts_with('#') && !is_predefined(body) {
                edges.push((body.to_string(), UseContext::AttributeValue));
            }
            rest = &rest[at + len..];
        } else {
            break;
        }
    }
}

/// Stage B: tokenize replacement text as the `content` production (§4.5), reporting events.
/// Anything that Expat would reject is an error.
fn tokenize_content(text: &str, sink: &mut dyn FnMut(Event, std::ops::Range<usize>) -> Result<(), Reason>) -> Result<(), Reason> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_start_tag*1,type.Vec*2";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let mut i = 0;
    let mut open: Vec<&str> = Vec::new();
    let mut soft_error: Option<Reason> = None;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(body) = rest.strip_prefix("<!--") {
            let end = body.find("--").ok_or(Reason::BadMarkup)?;
            if !body[end..].starts_with("-->") || !all_xml_chars(&body[..end]) {
                return Err(Reason::BadMarkup);
            }
            sink(Event::Other, i..i + 4 + end + 3)?;
            i += 4 + end + 3;
        } else if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").ok_or(Reason::BadMarkup)?;
            if !all_xml_chars(&body[..end]) {
                return Err(Reason::BadMarkup);
            }
            sink(Event::Other, i..i + 9 + end + 3)?;
            i += 9 + end + 3;
        } else if let Some(body) = rest.strip_prefix("<?") {
            let end = body.find("?>").ok_or(Reason::BadMarkup)?;
            let inner = &body[..end];
            let target_end = inner.find(is_space).unwrap_or(inner.len());
            let target = &inner[..target_end];
            if target.eq_ignore_ascii_case("xml") || !craft_xml::is_name(target) || !all_xml_chars(inner) {
                return Err(Reason::BadMarkup);
            }
            sink(Event::Pi(target.to_string()), i..i + 2 + end + 2)?;
            i += 2 + end + 2;
        } else if rest.starts_with("<!") {
            return Err(Reason::BadMarkup);
        } else if let Some(body) = rest.strip_prefix("</") {
            let end = body.find('>').ok_or(Reason::BadMarkup)?;
            let name = body[..end].trim_end_matches(is_space);
            if !craft_xml::is_name(name) || open.pop() != Some(name) {
                return Err(Reason::BadMarkup);
            }
            sink(Event::ETag, i..i + 2 + end + 1)?;
            i += 2 + end + 1;
        } else if rest.starts_with('<') {
            let (name, attrs, empty, len) = parse_start_tag(rest)?;
            if !empty {
                open.push(&rest[1..1 + name.len()]);
            }
            sink(Event::STag(TagInfo { name: name.to_string(), attrs, empty }), i..i + len)?;
            i += len;
        } else if rest.starts_with('&') {
            let (body, len) = reference_at(rest)?;
            if !body.starts_with('#') && !is_predefined(body) {
                sink(Event::Ref(body.to_string(), UseContext::Content), i..i + len)?;
            }
            i += len;
        } else {
            let end = rest.find(['<', '&']).unwrap_or(rest.len());
            let run = &rest[..end];
            if run.find("]]>").is_some() || !all_xml_chars(run) {
                // Keep tokenizing so every active reference is still found (order independence).
                soft_error.get_or_insert(Reason::BadText);
            }
            i += end;
        }
    }
    match soft_error {
        Some(reason) => Err(reason),
        None if open.is_empty() => Ok(()),
        None => Err(Reason::BadMarkup),
    }
}

type StartTag<'a> = (&'a str, Vec<(String, String)>, bool, usize);

/// Parse a start or empty-element tag at the start of `s`: name, attributes, emptiness, length.
fn parse_start_tag(s: &str) -> Result<StartTag<'_>, Reason> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_start_tag*1,type.HashSet*1,type.Vec*2";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let bad = Reason::BadMarkup;
    let body = &s[1..];
    let name_end = body.find(|c: char| is_space(c) || c == '>' || c == '/').ok_or(bad)?;
    let name = &body[..name_end];
    if !craft_xml::is_name(name) {
        return Err(bad);
    }
    let mut pos = 1 + name_end;
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut names = HashSet::new();
    loop {
        let rest = &s[pos..];
        let trimmed = rest.trim_start_matches(is_space);
        let had_space = trimmed.len() != rest.len();
        pos += rest.len() - trimmed.len();
        if let Some(_tail) = trimmed.strip_prefix('>') {
            return Ok((name, attrs, false, pos + 1));
        }
        if trimmed.starts_with("/>") {
            return Ok((name, attrs, true, pos + 2));
        }
        if !had_space {
            return Err(bad);
        }
        let key_end = trimmed.find(|c: char| is_space(c) || c == '=').ok_or(bad)?;
        let key = &trimmed[..key_end];
        if !craft_xml::is_name(key) || !names.insert(key) {
            return Err(bad);
        }
        let after = trimmed[key_end..].trim_start_matches(is_space);
        let after = after.strip_prefix('=').ok_or(bad)?.trim_start_matches(is_space);
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\'')).ok_or(bad)?;
        let value_body = &after[1..];
        let value_end = value_body.find(quote).ok_or(bad)?;
        let value = &value_body[..value_end];
        if value.find('<').is_some() || !all_xml_chars(value) {
            return Err(bad);
        }
        let mut rest_value = value;
        while let Some(at) = rest_value.find('&') {
            let (_, len) = reference_at(&rest_value[at..]).map_err(|_| bad)?;
            rest_value = &rest_value[at + len..];
        }
        attrs.push((key.to_string(), value.to_string()));
        pos = s.len() - after.len() + 1 + value_end + 1;
    }
}

/// Decode predefined and character references in a namespace URI value; `None` when it holds an
/// entity reference this stage cannot resolve.
fn is_single_named_reference(literal: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let Some(inner) = literal.strip_prefix('&').and_then(|r| r.strip_suffix(';')) else { return false };
    !inner.is_empty() && !inner.starts_with('#') && inner.chars().all(|c| c != '&' && c != ';')
}

fn namespace_value(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let (body, len) = reference_at(&rest[at..]).ok()?;
        if let Some(num) = body.strip_prefix('#') {
            out.push(crate::xml::decode_char_ref(num)?);
        } else {
            out.push(match body {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => return None,
            });
        }
        rest = &rest[at + len..];
    }
    out.push_str(rest);
    Some(out.replace(['\t', '\r', '\n'], " "))
}

fn valid_qname(name: &str) -> bool {
    let mut parts = name.split(':');
    parts.next().is_some_and(craft_xml::is_name) && parts.next().is_none_or(craft_xml::is_name) && parts.next().is_none()
}

fn illegal_binding(prefix: Option<&str>, value: &str) -> bool {
    match prefix {
        None => matches!(value, XML_NS | XMLNS_NS),
        Some("xmlns") => true,
        Some("xml") => value != XML_NS,
        Some(_) => value.is_empty() || matches!(value, XML_NS | XMLNS_NS),
    }
}

/// Namespace-well-formedness of one start tag in its inclusion scope (pushes a binding frame).
fn ns_start_tag(tag: &str, attrs: &[(String, String)], scope: &NsScope<'_>, frames: &mut Vec<Vec<(String, String)>>) -> Result<(), Reason> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1,type.Vec*8";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let bad = Reason::Namespace;
    let mut frame: Vec<(String, String)> = Vec::new();
    let mut plain: Vec<(&str, &str)> = Vec::new();
    for (key, value) in attrs {
        let prefix = if key == "xmlns" { Some(None) } else { key.strip_prefix("xmlns:").map(Some) };
        if let Some(prefix) = prefix {
            if key.starts_with("xmlns:") && !valid_qname(key) {
                return Err(bad);
            }
            let uri = namespace_value(value).ok_or(bad)?;
            if illegal_binding(prefix, &uri) {
                return Err(bad);
            }
            if let Some(p) = prefix {
                if frame.iter().any(|(n, _)| n == p) {
                    return Err(bad);
                }
                frame.push((p.to_string(), uri));
            }
            continue;
        }
        if !valid_qname(key) {
            return Err(bad);
        }
        plain.push((key.as_str(), value.as_str()));
    }
    frames.push(frame);
    let lookup = |frames: &Vec<Vec<(String, String)>>, prefix: &str| -> Option<String> {
        for f in frames.iter().rev() {
            if let Some((_, uri)) = f.iter().find(|(n, _)| n == prefix) {
                return Some(uri.clone());
            }
        }
        scope.lookup(prefix)
    };
    if !valid_qname(tag) {
        return Err(bad);
    }
    if let Some((prefix, _)) = tag.split_once(':')
        && (prefix == "xmlns" || lookup(frames, prefix).is_none())
    {
        return Err(bad);
    }
    let mut seen = HashSet::new();
    for (key, _) in plain {
        let expanded = match key.split_once(':') {
            Some((prefix, local)) => {
                if prefix == "xmlns" {
                    return Err(bad);
                }
                (lookup(frames, prefix).ok_or(bad)?, local.to_string())
            }
            None => (String::new(), key.to_string()),
        };
        if !seen.insert(expanded) {
            return Err(bad);
        }
    }
    Ok(())
}

/// The single writer of a part's `entity_coverage_complete`: a join over every result.
pub(crate) struct CoverageFold {
    entity_coverage_complete: bool,
    first_loss: Option<Reason>,
    content_unexamined: bool,
}

/// What a scanner should do after folding one result.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Folded {
    /// Coverage was lost by this result (callers emit their note on the first loss).
    pub lost: bool,
    /// An element-content result whose replacement fact collectors cannot see.
    pub content_unexamined: bool,
}

impl CoverageFold {
    pub(crate) fn new() -> Self {
        CoverageFold { entity_coverage_complete: true, first_loss: None, content_unexamined: false }
    }

    /// Join one result. `markup_modelled` is true when the part's reader reads the expansion itself
    /// (relationships parts), so replacement markup does not hide facts.
    pub(crate) fn join(&mut self, cov: Coverage, ctx: UseContext, markup_modelled: bool) -> Folded {
        let unverified = cov.reason();
        if let Some(reason) = unverified {
            self.first_loss.get_or_insert(reason);
        }
        let lost = unverified.is_some() || (cov.is_verified() && !cov.facts_ok() && !markup_modelled);
        let unexamined = lost && ctx == UseContext::Content;
        if lost {
            self.lose(Reason::BadText);
        }
        self.content_unexamined |= unexamined;
        Folded { lost, content_unexamined: unexamined }
    }

    /// Join a declaration-level or DTD-default result (facts are not read from these).
    pub(crate) fn join_structural(&mut self, cov: Coverage) -> bool {
        let lost = matches!(cov, Coverage::Unverified(_));
        if let Coverage::Unverified(reason) = cov {
            self.lose(reason);
        }
        lost
    }

    /// The one place `entity_coverage_complete` is written: coverage only goes down.
    fn lose(&mut self, reason: Reason) {
        self.first_loss.get_or_insert(reason);
        self.entity_coverage_complete = false;
    }

    pub(crate) fn complete(&self) -> bool {
        self.entity_coverage_complete
    }

    pub(crate) fn content_unexamined(&self) -> bool {
        self.content_unexamined
    }

    pub(crate) fn first_loss(&self) -> Option<Reason> {
        self.first_loss
    }
}

/// Coverage accounting over the remainder of a part after the fact scan stopped (§1, "Scan-loop
/// rule"): every named reference in the remaining input is joined; undecidable input is
/// `Unverified`, never skipped. `text` is the remainder, starting between events.
pub(crate) fn account_remainder(table: &EntityTable, text: &str, scope: &NsScope<'_>, fold: &mut CoverageFold, markup_modelled: bool) {
    if !text.find('&').is_some() {
        return;
    }
    let mut i = 0;
    let mut in_tag_ok = true;
    while i < text.len() && in_tag_ok {
        let rest = &text[i..];
        if let Some(body) = rest.strip_prefix("<!--") {
            match body.find("-->") {
                Some(end) => i += 4 + end + 3,
                None => in_tag_ok = false,
            }
        } else if let Some(body) = rest.strip_prefix("<![CDATA[") {
            match body.find("]]>") {
                Some(end) => i += 9 + end + 3,
                None => in_tag_ok = false,
            }
        } else if let Some(body) = rest.strip_prefix("<?") {
            match body.find("?>") {
                Some(end) => i += 2 + end + 2,
                None => in_tag_ok = false,
            }
        } else if rest.starts_with("<!") {
            in_tag_ok = false;
        } else if rest.starts_with('<') {
            // A tag: references live in its quoted attribute values only.
            let mut quote = None;
            let mut end = None;
            for (k, ch) in rest.char_indices().skip(1) {
                match (quote, ch) {
                    (None, '>') => {
                        end = Some(k + 1);
                        break;
                    }
                    (None, '"' | '\'') => quote = Some(ch),
                    (Some(q), c) if q == c => quote = None,
                    (Some(_), '&') => {
                        if let Ok((body, _)) = reference_at(&rest[k..])
                            && !body.starts_with('#')
                            && !is_predefined(body)
                        {
                            account_one(table, body, UseContext::AttributeValue, scope, fold, markup_modelled);
                        }
                        // A malformed `&` is a host-markup defect, not a reference occurrence (Amendment 5).
                    }
                    _ => {}
                }
            }
            match end {
                Some(len) => i += len,
                None => in_tag_ok = false,
            }
        } else if rest.starts_with('&') {
            match reference_at(rest) {
                Ok((body, len)) => {
                    if !body.starts_with('#') && !is_predefined(body) {
                        account_one(table, body, UseContext::Content, scope, fold, markup_modelled);
                    }
                    i += len;
                }
                Err(_) => {
                    // Not a reference occurrence (a raw `&`): the host scan reports it.
                    i += 1;
                }
            }
        } else {
            i += rest.find(['<', '&']).unwrap_or(rest.len());
        }
    }
    if !in_tag_ok {
        fold.join_structural(Coverage::Unverified(Reason::Remainder));
    }
}

fn account_one(table: &EntityTable, name: &str, ctx: UseContext, scope: &NsScope<'_>, fold: &mut CoverageFold, markup_modelled: bool) {
    let cov = if table.is_declared(name) && table.is_retained(name) {
        table.verify(name, ctx, scope)
    } else {
        Coverage::Unverified(if table.is_declared(name) { Reason::UnresolvedSubset } else { Reason::Undeclared })
    };
    // A cycle only reached after the scan stopped is accounted like any other.
    fold.join(cov, ctx, markup_modelled);
}

/// Expand an entity's replacement text for a relationships reader: references in content
/// positions are replaced recursively; everything else is copied verbatim.
fn expand_replacement(table: &EntityTable, name: &str, depth: usize, out: &mut String, limit: usize) -> Option<()> {
    observation_contract! {
        rules: "-";
        collections: "field.decls*1,type.Vec*2";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    if depth > MAX_INCLUSION_DEPTH || out.len() > limit {
        return None;
    }
    let text = table.decls.get(name)?.value.as_ref().ok()?;
    let mut spans: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    tokenize_content(text, &mut |ev, span| {
        if let Event::Ref(child, UseContext::Content) = ev {
            spans.push((span, child));
        }
        Ok(())
    })
    .ok()?;
    let mut at = 0;
    for (span, child) in spans {
        out.push_str(&text[at..span.start]);
        expand_replacement(table, &child, depth + 1, out, limit)?;
        at = span.end;
    }
    out.push_str(&text[at..]);
    (out.len() <= limit).then_some(())
}

/// The relationships reader's view of a part (`package::load_rels`): the document with the content
/// references of its internal entities replaced by their replacement text, as Expat delivers it,
/// plus the coverage fold over every reference and the DTD. The view is `None` when coverage was
/// lost, and the part is then read as written.
pub(crate) fn rels_view(text: &str, caps: Caps) -> (Option<String>, CoverageFold) {
    observation_contract! {
        rules: "-";
        collections: "access.is_complete*1,type.Vec*3";
        scope: "source-local bounded extraction of internal DOCTYPE entity declarations and one entity expansion";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "withhold coverage (Unverified) and let the caller join it; coverage never rises";
        package_loss: "independent";
    }

    let mut fold = CoverageFold::new();
    if !text.find("<!DOCTYPE").is_some() {
        return (None, fold);
    }
    let mut reader = crate::xml::XmlReader::new(text);
    let mut buf = Vec::new();
    let mut table: Option<EntityTable> = None;
    let mut depth = 0usize;
    let mut splices: Vec<(usize, usize, String)> = Vec::new();
    loop {
        let before = usize::try_from(reader.buffer_position()).unwrap_or(text.len());
        let Ok(event) = reader.read_event_into(&mut buf) else {
            if let Some(t) = &table {
                account_remainder(t, text.get(before..).unwrap_or(""), &NsScope::rels(reader.resolver()), &mut fold, true);
            }
            return (None, fold);
        };
        let after = usize::try_from(reader.buffer_position()).unwrap_or(text.len());
        let mut opens = false;
        let is_start = matches!(event, quick_xml::events::Event::Start(_));
        match event {
            quick_xml::events::Event::DocType(e) => {
                let t = EntityTable::from_internal_subset(e.as_ref(), caps);
                fold.join_structural(t.declaration_coverage());
                fold.join_structural(t.dtd_use_coverage());
                table = Some(t);
            }
            quick_xml::events::Event::Start(e) | quick_xml::events::Event::Empty(e) => {
                if let Some(t) = &table {
                    let scope = NsScope::rels(reader.resolver());
                    collect_attribute_ref_coverage(t, e.attributes_raw(), &scope, &mut fold);
                }
                opens = true;
            }
            quick_xml::events::Event::End(_) => depth = depth.saturating_sub(1),
            quick_xml::events::Event::GeneralRef(e) => {
                let name = String::from_utf8_lossy(e.as_ref()).into_owned();
                if let (false, Some(t)) = (name.starts_with('#') || is_predefined(&name), &table) {
                    let scope = NsScope::rels(reader.resolver());
                    let cov = if t.is_retained(&name) {
                        t.verify(&name, UseContext::Content, &scope)
                    } else {
                        Coverage::Unverified(Reason::UnresolvedSubset)
                    };
                    fold.join(cov, UseContext::Content, true);
                    if depth > 0 {
                        splices.push((before, after, name));
                    }
                }
            }
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
        if opens && is_start {
            depth += 1;
        }
        buf.clear();
    }
    let Some(t) = table else { return (None, fold) };
    if !fold.complete() || !t.is_complete() {
        return (None, fold);
    }
    let limit = text.len().saturating_mul(2).saturating_add(8192);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, name) in splices {
        out.push_str(&text[at..start]);
        if expand_replacement(&t, &name, 0, &mut out, limit).is_none() {
            fold.join_structural(Coverage::Unverified(Reason::Budget));
            return (None, fold);
        }
        at = end;
    }
    out.push_str(&text[at..]);
    (Some(out), fold)
}

fn collect_attribute_ref_coverage(table: &EntityTable, raw: &[u8], scope: &NsScope<'_>, fold: &mut CoverageFold) {
    let text = String::from_utf8_lossy(raw);
    let mut rest: &str = &text;
    while let Some(at) = rest.find('&') {
        match reference_at(&rest[at..]) {
            Ok((body, len)) => {
                if !body.starts_with('#') && !is_predefined(body) {
                    account_one(table, body, UseContext::AttributeValue, scope, fold, true);
                }
                rest = &rest[at + len..];
            }
            Err(_) => break,
        }
    }
}

impl Caps {
    /// Caps for a part whose DOCTYPE is `subset_len` bytes: the walk may tokenize every
    /// declaration a few times over.
    pub(crate) fn max_work(self, work: usize) -> Caps {
        Caps { work: self.work.max(work), ..self }
    }

    pub(crate) fn for_subset(subset_len: usize, decls: usize) -> Caps {
        Caps { decls, work: subset_len.saturating_mul(4).saturating_add(100_000) }
    }
}

#[cfg(test)]
mod table_tests {
    //! Direct assertions on the table for DTD-default cells (Amendment 4 section 2.7 and
    //! Amendment 6): the rels cells are otherwise masked by the relationship reader's own
    //! unsupported-subset result, so these keep them from being vacuous.
    use super::*;

    fn table(subset: &str) -> EntityTable {
        let d = format!("DOCTYPE r [{subset}]");
        EntityTable::from_internal_subset(d.as_bytes(), Caps { decls: 100, work: 100_000 })
    }

    const A: &str = r#"<!ATTLIST r dd CDATA "&t;">"#;

    fn ok(subset: &str) -> bool {
        table(subset).dtd_use_coverage().is_verified()
    }

    fn reason(subset: &str) -> Option<Reason> {
        table(subset).dtd_use_coverage().reason()
    }

    #[test]
    fn backward_defaults_verify() {
        assert!(ok(&format!(r#"<!ENTITY t "v">{A}"#)), "D1");
        assert!(ok(r#"<!ENTITY t "v"><!ENTITY a "&t;"><!ATTLIST r dd CDATA "&a;">"#), "D2");
        assert!(ok(r#"<!ATTLIST r dd CDATA "100%">"#), "no named reference");
        assert!(ok(r#"<!ENTITY lt "<b/>"><!ATTLIST r dd CDATA "&lt;">"#), "D14 predefined stays predefined");
    }

    #[test]
    fn forward_defaults_are_not_yet_declared() {
        for subset in [
            format!(r#"{A}<!ENTITY t "v">"#),
            r#"<!ENTITY a "&t;"><!ATTLIST r dd CDATA "&a;"><!ENTITY t "v">"#.to_string(),
            r#"<!ATTLIST r dd CDATA #FIXED "&t;"><!ENTITY t "v">"#.to_string(),
        ] {
            assert!(reason(&subset) == Some(Reason::DtdDefaultNotYetDeclared), "{subset}");
        }
    }

    #[test]
    fn taint_and_unmodelled_sources() {
        assert!(reason(&format!(r#"<!ENTITY % p ""> %p; <!ENTITY t "v">{A}"#)) == Some(Reason::DtdDefaultTainted));
        assert!(table(&format!(r#"<!ENTITY % p ""><!ENTITY t "v">{A}%p;"#)).dtd_use_coverage().is_verified());
    }

    #[test]
    fn defect_kind_defaults_are_unverified() {
        for entity in [
            r#"<!ENTITY t "<a/>">"#,
            r#"<!ENTITY t "&#60;">"#,
            r#"<!ENTITY t "x&t;">"#,
            r#"<!ENTITY t "x&u;"><!ENTITY u "&t;">"#,
            "",
            r#"<!ENTITY t SYSTEM "x.ent">"#,
        ] {
            assert!(reason(&format!("{entity}{A}")).is_some(), "{entity}");
        }
    }

    #[test]
    fn bare_alias_cycles_in_defaults_are_recursive() {
        // Amendment 6: CycleOnlyAlias converts to Unverified(Recursive) inside dtd_use_coverage only.
        for entity in [r#"<!ENTITY t "&t;">"#, r#"<!ENTITY t "&u;"><!ENTITY u "&t;">"#] {
            let t = table(&format!("{entity}{A}"));
            assert!(t.dtd_use_coverage() == Coverage::Unverified(Reason::Recursive), "{entity}");
            // verify() itself is unchanged: the same cycle at an ordinary use site preserves coverage.
            assert!(t.verify("t", UseContext::Content, &NsScope::none()) == Coverage::CycleOnlyAlias, "{entity}");
            assert!(t.verify("t", UseContext::AttributeValue, &NsScope::none()) == Coverage::CycleOnlyAlias, "{entity}");
        }
        // A cycle whose members carry text stays Recursive on both paths.
        let t = table(&format!(r#"<!ENTITY t "x&t;">{A}"#));
        assert!(t.dtd_use_coverage() == Coverage::Unverified(Reason::Recursive));
    }

    fn content_cov(subset: &str, caps: Caps) -> Coverage {
        let d = format!("DOCTYPE r [{subset}]");
        EntityTable::from_internal_subset(d.as_bytes(), caps).verify("t", UseContext::Content, &NsScope::none())
    }

    fn small() -> Caps {
        Caps { decls: 100, work: 100_000 }
    }

    #[test]
    fn replacement_text_rules_are_each_decided_in_stage_b() {
        // Each defect is rejected on its own; the matching well-formed text is verified.
        for (bad, good) in
            [(r#"<a></b>"#, r#"<a></a>"#), (r#"<a>"#, r#"<a/>"#), (r#"<a b='1' b='2'/>"#, r#"<a b='1' c='2'/>"#), (r#"<a b='<'/>"#, r#"<a b='>'/>"#)]
        {
            assert!(content_cov(&format!(r#"<!ENTITY t "{bad}">"#), small()).reason().is_some(), "{bad}");
            assert!(content_cov(&format!(r#"<!ENTITY t "{good}">"#), small()).is_verified(), "{good}");
        }
    }

    #[test]
    fn declared_literals_must_be_xml_chars() {
        let bad = format!("<!ENTITY t \"a{}b\">", '\u{1}');
        let d = format!("DOCTYPE r [{bad}]");
        let table = EntityTable::from_internal_subset(d.as_bytes(), small());
        assert!(matches!(table.declaration_coverage(), Coverage::Unverified(_)));
        assert!(content_cov(&bad, small()).reason().is_some());
    }

    #[test]
    fn use_site_rule_withholds_entities_declared_after_unsupported_constructs() {
        assert!(content_cov(r#"<!ELEMENT r ANY><!ENTITY t "v">"#, small()).reason() == Some(Reason::UnresolvedSubset));
        assert!(content_cov(r#"<!ENTITY t "v"><!ELEMENT r ANY>"#, small()).is_verified());
    }

    #[test]
    fn expansion_size_is_bounded_independently_of_work() {
        let big = "x".repeat(600_000);
        let caps = Caps { decls: 100, work: 50_000_000 };
        assert!(content_cov(&format!(r#"<!ENTITY l0 "{big}"><!ENTITY t "&l0;">"#), caps).is_verified());
        assert!(content_cov(&format!(r#"<!ENTITY l0 "{big}"><!ENTITY t "&l0;&l0;">"#), caps).reason() == Some(Reason::Budget));
    }

    #[test]
    fn rels_fold_loses_coverage_for_defaults() {
        let rels = |subset: &str| {
            let text = format!(
                r#"<!DOCTYPE Relationships [{subset}]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            );
            let (view, fold) = rels_view(&text, Caps { decls: 100, work: 100_000 });
            (view.is_some(), fold.complete())
        };
        let a = r#"<!ATTLIST Relationships dd CDATA "&t;">"#;
        assert_eq!(rels(&format!(r#"{a}<!ENTITY t "v">"#)), (false, false), "forward default");
        assert_eq!(rels(&format!(r#"<!ENTITY t "&t;">{a}"#)), (false, false), "bare self alias default");
    }
}
