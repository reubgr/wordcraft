//! Bounded name resolution and absence polarity for the closed observation grammar.
//! Unsupported tainted operations fail closed; this is deliberately not a Rust type checker.
use crate::{ident, tokens};
use serde_json::{Value, json};
use std::collections::HashMap;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{
    visit::{self, Visit},
    *,
};

#[derive(Clone, Default)]
pub(crate) struct Names {
    aliases: HashMap<String, String>,
}
impl Names {
    pub(crate) fn from_file(file: &File) -> Self {
        fn imports(tree: &UseTree, prefix: String, out: &mut HashMap<String, String>) {
            match tree {
                UseTree::Path(p) => imports(&p.tree, format!("{prefix}{}::", ident(&p.ident)), out),
                UseTree::Name(n) => {
                    out.insert(ident(&n.ident), format!("{prefix}{}", ident(&n.ident)));
                }
                UseTree::Rename(n) => {
                    out.insert(ident(&n.rename), format!("{prefix}{}", ident(&n.ident)));
                }
                UseTree::Group(g) => {
                    for t in &g.items {
                        imports(t, prefix.clone(), out);
                    }
                }
                UseTree::Glob(_) => {} // The syntax recognizer rejects these.
            }
        }
        let mut result = Self::default();
        for item in &file.items {
            match item {
                Item::Use(u) => imports(&u.tree, String::new(), &mut result.aliases),
                Item::Type(t) => {
                    result.aliases.insert(ident(&t.ident), tokens(&t.ty));
                }
                _ => {}
            }
        }
        result
    }
    pub(crate) fn resolve(&self, text: &str) -> String {
        fn expand(names: &Names, text: &str, active: &mut Vec<String>) -> String {
            let mut result = String::new();
            let mut word = String::new();
            let flush = |word: &mut String, result: &mut String, active: &mut Vec<String>| {
                if !result.trim_end().ends_with(':')
                    && !active.contains(word)
                    && active.len() < 32
                    && let Some(target) = names.aliases.get(word)
                {
                    active.push(word.clone());
                    result.push_str(&expand(names, target, active));
                    active.pop();
                } else {
                    result.push_str(word);
                }
                word.clear();
            };
            for ch in text.chars() {
                if is_ident_char(ch) {
                    word.push(ch);
                } else {
                    flush(&mut word, &mut result, active);
                    result.push(ch);
                }
            }
            flush(&mut word, &mut result, active);
            result
        }
        expand(self, text, &mut vec![])
    }
}

pub(crate) fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || (!ch.is_ascii() && !ch.is_whitespace())
}

fn replace_self(text: &str, self_type: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, result: &mut String| {
        if word == "Self" {
            result.push_str(self_type);
        } else {
            result.push_str(word);
        }
        word.clear();
    };
    for ch in text.chars() {
        if is_ident_char(ch) {
            word.push(ch);
        } else {
            flush(&mut word, &mut result);
            result.push(ch);
        }
    }
    flush(&mut word, &mut result);
    result
}

fn last(text: &str) -> &str {
    text.split("::").last().unwrap_or(text).trim()
}
fn lookup(name: &str) -> bool {
    matches!(name, "canonical_entry" | "entry_by_name" | "content_unavailable")
}
fn accessor(name: &str) -> bool {
    matches!(
        name,
        "prefix" | "is_complete" | "project" | "into_complete_set" | "missing" | "append" | "retain_budget" | "push_bounded" | "invalidate"
    )
}
fn raw_type(text: &str) -> bool {
    text.split(|c: char| !is_ident_char(c))
        .any(|w| matches!(w, "Package" | "Entry" | "ContentTypes" | "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet"))
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum RawOrigin {
    #[default]
    None,
    Known(String),
    Unknown,
}

#[derive(Clone, Default)]
struct Origin {
    callable: Option<String>,
    source: Option<String>,
    raw_origin: RawOrigin,
    outcome: bool,
    raw: bool,
    limits: bool,
    prefix: bool,
    membership: bool,
}

fn assign_target_path(expr: &Expr) -> Option<&ExprPath> {
    match expr {
        Expr::Path(p) => Some(p),
        Expr::Paren(p) => assign_target_path(&p.expr),
        Expr::Group(g) => assign_target_path(&g.expr),
        _ => None,
    }
}

fn join_raw_origin(a_raw: bool, a: &RawOrigin, b_raw: bool, b: &RawOrigin) -> RawOrigin {
    match (a_raw, b_raw) {
        (false, false) => RawOrigin::None,
        (true, true) => match (a, b) {
            (RawOrigin::Known(left), RawOrigin::Known(right)) if left == right => RawOrigin::Known(left.clone()),
            _ => RawOrigin::Unknown,
        },
        // One path is raw and the other is non-raw/unclassified: retain raw taint
        // conservatively, but do not claim the raw path's specific origin.
        (true, false) | (false, true) => RawOrigin::Unknown,
    }
}

fn join_origin(a: &Origin, b: &Origin) -> Origin {
    Origin {
        callable: if a.callable == b.callable { a.callable.clone() } else { a.callable.clone().or_else(|| b.callable.clone()) },
        source: if a.source == b.source { a.source.clone() } else { None },
        raw_origin: join_raw_origin(a.raw, &a.raw_origin, b.raw, &b.raw_origin),
        outcome: a.outcome || b.outcome,
        raw: a.raw || b.raw,
        limits: a.limits || b.limits,
        prefix: a.prefix || b.prefix,
        membership: a.membership || b.membership,
    }
}

fn join_bindings(branches: &[HashMap<String, Origin>]) -> HashMap<String, Origin> {
    let Some((first, rest)) = branches.split_first() else {
        return HashMap::new();
    };
    let mut keys: Vec<&String> = first.keys().collect();
    for map in rest {
        for k in map.keys() {
            if !first.contains_key(k) && !keys.contains(&k) {
                keys.push(k);
            }
        }
    }
    let default = Origin::default();
    let mut out = HashMap::with_capacity(keys.len());
    for key in keys {
        let mut acc = first.get(key).unwrap_or(&default).clone();
        for map in rest {
            acc = join_origin(&acc, map.get(key).unwrap_or(&default));
        }
        out.insert(key.clone(), acc);
    }
    out
}

fn resolution_type(text: &str) -> bool {
    text.split(|c: char| !is_ident_char(c)).any(|word| word == "Resolution")
}
fn absence_return(output: &ReturnType, names: &Names, self_type: &str) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };
    let resolved = names.resolve(&replace_self(&tokens(ty), self_type));
    let resolved = resolved.trim().trim_start_matches('(').trim_end_matches(')').trim();
    let head = resolved.split('<').next().unwrap_or_default();
    matches!(head.rsplit("::").next().unwrap_or_default().trim(), "bool" | "Option" | "Resolution")
}

pub(crate) fn analyze(sig: &Signature, block: &Block, names: &Names, file: &str, self_type: &str) -> Value {
    let mut audit = Flow {
        names: names.clone(),
        bindings: HashMap::new(),
        scopes: vec![],
        issues: vec![],
        calls: vec![],
        call_paths: vec![],
        file: file.into(),
        returns_absence: absence_return(&sig.output, names, self_type),
        function: ident(&sig.ident),
        self_type: self_type.into(),
        negative: false,
        accessors: vec![],
        scrub_paths: vec![],
        positive_membership: vec![],
        scalar_reads: vec![],
        callable_context: 0,
        state_depth: 0,
        state_predicates: vec![],
    };
    for input in &sig.inputs {
        match input {
            FnArg::Typed(p) => {
                let spelled = tokens(&p.ty);
                let resolved = names.resolve(&spelled);
                let raw = raw_type(&resolved);
                let raw_origin = if raw {
                    RawOrigin::Known(if resolved == spelled { spelled } else { format!("{spelled} -> resolves to {resolved}") })
                } else {
                    RawOrigin::None
                };
                audit.bind(
                    &p.pat,
                    Origin {
                        raw,
                        raw_origin,
                        outcome: resolution_type(&resolved),
                        limits: resolved.split_whitespace().last() == Some("Limits"),
                        ..Origin::default()
                    },
                );
            }
            FnArg::Receiver(_) => {
                let resolved = names.resolve(self_type);
                let raw = raw_type(&resolved);
                let raw_origin = if raw {
                    RawOrigin::Known(if resolved == self_type { self_type.into() } else { format!("{self_type} -> resolves to {resolved}") })
                } else {
                    RawOrigin::None
                };
                audit.bindings.insert("self".into(), Origin { raw, raw_origin, outcome: resolution_type(&resolved), ..Origin::default() });
            }
        }
    }
    audit.visit_block(block);
    json!({"issues":audit.issues,"lookups":audit.calls,"call_paths":audit.call_paths,"state_predicates":audit.state_predicates,"accessors":audit.accessors,"scrub_paths":audit.scrub_paths,"positive_membership":audit.positive_membership,"scalar_reads":audit.scalar_reads})
}
#[derive(Clone)]
struct Flow {
    names: Names,
    bindings: HashMap<String, Origin>,
    scopes: Vec<HashMap<String, Option<Origin>>>,
    issues: Vec<String>,
    calls: Vec<String>,
    call_paths: Vec<String>,
    file: String,
    function: String,
    returns_absence: bool,
    self_type: String,
    negative: bool,
    accessors: Vec<String>,
    scrub_paths: Vec<String>,
    positive_membership: Vec<String>,
    scalar_reads: Vec<String>,
    callable_context: usize,
    state_depth: usize,
    state_predicates: Vec<String>,
}
impl Flow {
    fn issue(&mut self, message: &str) {
        self.issues.push(message.into());
    }
    fn path(&self, p: &ExprPath) -> String {
        self.names.resolve(&replace_self(&tokens(p), &self.self_type))
    }
    fn merge_call_args(&self, values: impl IntoIterator<Item = Origin>) -> Origin {
        let mut result = Origin::default();
        for v in values {
            result.prefix |= v.prefix;
            if v.raw {
                result.raw_origin = if !result.raw { v.raw_origin } else { join_raw_origin(true, &result.raw_origin, true, &v.raw_origin) };
                result.raw = true;
            }
            result.outcome |= v.outcome;
            result.membership |= v.membership;
        }
        result
    }
    fn join_origins(&self, values: impl IntoIterator<Item = Origin>) -> Origin {
        let mut iter = values.into_iter();
        let Some(mut acc) = iter.next() else {
            return Origin::default();
        };
        for v in iter {
            acc = join_origin(&acc, &v);
        }
        acc
    }
    fn pop_scope(&mut self) {
        if let Some(declared) = self.scopes.pop() {
            for (name, previous) in declared {
                if let Some(origin) = previous {
                    self.bindings.insert(name, origin);
                } else {
                    self.bindings.remove(&name);
                }
            }
        }
    }
    fn bind(&mut self, pat: &Pat, origin: Origin) {
        match pat {
            Pat::Ident(p) => {
                let name = ident(&p.ident);
                if let Some((_, sub)) = &p.subpat {
                    self.bind(sub, origin.clone());
                }
                if p.by_ref.is_none()
                    && p.mutability.is_none()
                    && p.subpat.is_none()
                    && matches!(name.as_str(), "None" | "Absent" | "Unknown" | "Ambiguous" | "One" | "Some" | "Ok" | "Err")
                {
                    return;
                }
                if let Some(scope) = self.scopes.last_mut() {
                    scope.entry(name.clone()).or_insert_with(|| self.bindings.get(&name).cloned());
                }
                self.bindings.insert(name, origin);
            }
            Pat::Or(p) => {
                for case in &p.cases {
                    self.bind(case, origin.clone());
                }
            }
            Pat::Type(p) => self.bind(&p.pat, origin),
            Pat::Paren(p) => self.bind(&p.pat, origin),
            Pat::Reference(p) => self.bind(&p.pat, origin),
            Pat::Tuple(p) => {
                for p in &p.elems {
                    self.bind(p, origin.clone());
                }
            }
            Pat::Slice(p) => {
                for p in &p.elems {
                    self.bind(p, origin.clone());
                }
            }
            Pat::TupleStruct(p) => {
                let mut payload = origin;
                if matches!(last(&self.names.resolve(&tokens(&p.path))), "One" | "Some" | "Unknown" | "Ambiguous") {
                    // Extracting a proven payload removes the Option/Resolution query tag.
                    payload.outcome = false;
                    payload.membership = false;
                }
                for p in &p.elems {
                    self.bind(p, payload.clone());
                }
            }
            _ => {} // Unsupported named patterns are rejected by syntax recognition.
        }
    }
    fn bind_cond_lets(&mut self, expr: &Expr) {
        match expr {
            Expr::Let(l) => {
                let origin = self.origin(&l.expr);
                self.bind(&l.pat, origin);
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_)) => {
                self.bind_cond_lets(&b.left);
                self.bind_cond_lets(&b.right);
            }
            Expr::Paren(p) => self.bind_cond_lets(&p.expr),
            Expr::Group(g) => self.bind_cond_lets(&g.expr),
            _ => {}
        }
    }
    fn apply_assign(&mut self, target: &ExprPath, next: Origin, report_issues: bool) {
        let key = tokens(target);
        let old = self.bindings.get(&key).cloned().unwrap_or_default();
        if report_issues && (old.prefix || old.outcome || old.callable.is_some()) {
            self.issue("reassignment of tracked observation/callable provenance is unsupported");
        }
        let raw = old.raw || next.raw;
        let raw_origin = if next.raw {
            next.raw_origin
        } else if old.raw {
            RawOrigin::Unknown
        } else {
            RawOrigin::None
        };
        self.bindings.insert(key, Origin { raw, raw_origin, ..next });
    }
    fn origin(&self, expr: &Expr) -> Origin {
        match expr {
            Expr::Path(p) => {
                let path = self.path(p);
                if let Some(value) = self.bindings.get(&tokens(p)) {
                    return value.clone();
                }
                let name = last(&path);
                Origin {
                    callable: (lookup(name) || (accessor(name) && (path.contains("::") || p.qself.is_some())) || name == "canonical")
                        .then(|| name.into()),
                    source: Some(tokens(p)),
                    ..Origin::default()
                }
            }
            Expr::Call(c) => {
                let name = self.origin(&c.func).callable;
                match name.as_deref() {
                    Some("prefix") => Origin { prefix: true, ..Origin::default() },
                    Some(n) if lookup(n) => Origin { outcome: true, ..Origin::default() },
                    _ => {
                        let mut value = self.merge_call_args(c.args.iter().map(|arg| self.origin(arg)));
                        if let Expr::Path(p) = c.func.as_ref()
                            && matches!(last(&self.path(p)), "contains" | "contains_key" | "get" | "any")
                        {
                            value.membership |= value.prefix || value.raw;
                        }
                        value
                    }
                }
            }
            Expr::Tuple(t) => self.join_origins(t.elems.iter().map(|e| self.origin(e))),
            Expr::Array(t) => self.join_origins(t.elems.iter().map(|e| self.origin(e))),
            Expr::Index(i) => self.origin(&i.expr),
            Expr::Block(b) => self.block_origin(&b.block),
            Expr::If(i) => {
                let mut then_flow = self.clone();
                then_flow.simulate_expr(&i.cond);
                then_flow.scopes.push(HashMap::new());
                then_flow.bind_cond_lets(&i.cond);
                let then_origin = then_flow.simulate_block(&i.then_branch);
                then_flow.pop_scope();
                let mut else_flow = self.clone();
                else_flow.simulate_expr(&i.cond);
                let else_origin = i.else_branch.as_ref().map(|(_, e)| else_flow.origin(e)).unwrap_or_default();
                self.join_origins([then_origin, else_origin])
            }
            Expr::Match(m) => {
                let scrutinee = self.origin(&m.expr);
                let mut base_flow = self.clone();
                base_flow.simulate_expr(&m.expr);
                self.join_origins(m.arms.iter().map(|a| {
                    let mut arm_flow = base_flow.clone();
                    arm_flow.scopes.push(HashMap::new());
                    arm_flow.bind(&a.pat, scrutinee.clone());
                    if let Some((_, guard)) = &a.guard {
                        arm_flow.simulate_expr(guard);
                    }
                    arm_flow.origin(&a.body)
                }))
            }
            Expr::Reference(r) => self.origin(&r.expr),
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => self.origin(&u.expr),
            Expr::Cast(c) => self.origin(&c.expr),
            Expr::Try(t) => self.origin(&t.expr),
            Expr::Paren(p) => self.origin(&p.expr),
            Expr::Group(g) => self.origin(&g.expr),
            Expr::Field(f) => self.origin(&f.base),
            Expr::MethodCall(m) => {
                let origin = self.origin(&m.receiver);
                match ident(&m.method).as_str() {
                    "prefix" => Origin { prefix: true, ..Origin::default() },
                    "into_complete_set" | "is_complete" | "missing" => Origin::default(),
                    "contains" | "contains_key" | "any" | "all" | "get" | "find" | "is_none" | "is_some" | "is_some_and" => {
                        Origin { membership: origin.prefix || origin.raw, ..origin }
                    }
                    _ => origin,
                }
            }
            _ => Origin::default(),
        }
    }
    fn block_origin(&self, block: &Block) -> Origin {
        let mut nested = self.clone();
        nested.simulate_block(block)
    }
    fn simulate_block(&mut self, block: &Block) -> Origin {
        let names = self.names.clone();
        self.scopes.push(HashMap::new());
        let tail_index = match block.stmts.last() {
            Some(Stmt::Expr(_, None)) => Some(block.stmts.len() - 1),
            _ => None,
        };
        for (idx, stmt) in block.stmts.iter().enumerate() {
            if Some(idx) == tail_index {
                break;
            }
            self.simulate_stmt(stmt);
        }
        let result = match tail_index.and_then(|idx| block.stmts.get(idx)) {
            Some(Stmt::Expr(e, None)) => self.origin(e),
            _ => Origin::default(),
        };
        self.pop_scope();
        self.names = names;
        result
    }
    fn simulate_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Local(local) => {
                if let Some(init) = &local.init {
                    let init_origin = self.origin(&init.expr);
                    self.simulate_expr(&init.expr);
                    self.bind(&local.pat, init_origin);
                } else {
                    self.bind(&local.pat, Origin::default());
                }
            }
            Stmt::Item(Item::Use(item)) => {
                let file = File { shebang: None, attrs: vec![], items: vec![Item::Use(item.clone())] };
                self.names.aliases.extend(Names::from_file(&file).aliases);
            }
            Stmt::Item(Item::Type(item)) => {
                self.names.aliases.insert(ident(&item.ident), tokens(&item.ty));
            }
            Stmt::Expr(expr, _) => self.simulate_expr(expr),
            _ => {}
        }
    }
    fn simulate_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Assign(a) => {
                let next = self.origin(&a.right);
                self.simulate_expr(&a.right);
                if let Some(p) = assign_target_path(&a.left) {
                    self.apply_assign(p, next, false);
                }
            }
            Expr::Block(b) => {
                let _ = self.simulate_block(&b.block);
            }
            Expr::If(i) => {
                self.simulate_expr(&i.cond);
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                self.bind_cond_lets(&i.cond);
                let _ = self.simulate_block(&i.then_branch);
                self.pop_scope();
                let then_bindings = self.bindings.clone();
                self.bindings = base.clone();
                let else_bindings = if let Some((_, else_expr)) = &i.else_branch {
                    self.simulate_expr(else_expr);
                    self.bindings.clone()
                } else {
                    base
                };
                self.bindings = join_bindings(&[then_bindings, else_bindings]);
            }
            Expr::Match(m) => {
                let scrutinee = self.origin(&m.expr);
                self.simulate_expr(&m.expr);
                let mut base = self.bindings.clone();
                let mut arm_bindings = Vec::with_capacity(m.arms.len());
                for arm in &m.arms {
                    self.bindings = base.clone();
                    self.scopes.push(HashMap::new());
                    self.bind(&arm.pat, scrutinee.clone());
                    if let Some((_, guard)) = &arm.guard {
                        self.simulate_expr(guard);
                        // A failing guard's assignments survive into later arms.
                        base = join_bindings(&[base, self.bindings.clone()]);
                    }
                    self.simulate_expr(&arm.body);
                    self.pop_scope();
                    arm_bindings.push(self.bindings.clone());
                }
                if !arm_bindings.is_empty() {
                    self.bindings = join_bindings(&arm_bindings);
                }
            }
            Expr::While(w) => {
                self.simulate_expr(&w.cond);
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                self.bind_cond_lets(&w.cond);
                let _ = self.simulate_block(&w.body);
                self.pop_scope();
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::ForLoop(f) => {
                self.simulate_expr(&f.expr);
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                self.bind(&f.pat, Origin::default());
                let _ = self.simulate_block(&f.body);
                self.pop_scope();
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Loop(l) => {
                let base = self.bindings.clone();
                let _ = self.simulate_block(&l.body);
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Closure(c) => {
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                for input in &c.inputs {
                    self.bind(input, Origin::default());
                }
                self.simulate_expr(&c.body);
                self.pop_scope();
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Call(c) => {
                self.simulate_expr(&c.func);
                for arg in &c.args {
                    self.simulate_expr(arg);
                }
            }
            Expr::MethodCall(m) => {
                self.simulate_expr(&m.receiver);
                for arg in &m.args {
                    self.simulate_expr(arg);
                }
            }
            Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
                self.simulate_expr(&b.left);
                let base = self.bindings.clone();
                if matches!(b.op, BinOp::And(_)) {
                    self.scopes.push(HashMap::new());
                    self.bind_cond_lets(&b.left);
                    self.simulate_expr(&b.right);
                    self.pop_scope();
                } else {
                    self.simulate_expr(&b.right);
                }
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Binary(b) => {
                self.simulate_expr(&b.left);
                self.simulate_expr(&b.right);
            }
            Expr::Unary(u) => self.simulate_expr(&u.expr),
            Expr::Reference(r) => self.simulate_expr(&r.expr),
            Expr::Cast(c) => self.simulate_expr(&c.expr),
            Expr::Try(t) => self.simulate_expr(&t.expr),
            Expr::Field(f) => self.simulate_expr(&f.base),
            Expr::Index(i) => {
                self.simulate_expr(&i.expr);
                self.simulate_expr(&i.index);
            }
            Expr::Tuple(t) => {
                for elem in &t.elems {
                    self.simulate_expr(elem);
                }
            }
            Expr::Array(a) => {
                for elem in &a.elems {
                    self.simulate_expr(elem);
                }
            }
            Expr::Repeat(r) => {
                self.simulate_expr(&r.expr);
                self.simulate_expr(&r.len);
            }
            Expr::Struct(s) => {
                for field in &s.fields {
                    self.simulate_expr(&field.expr);
                }
                if let Some(rest) = &s.rest {
                    self.simulate_expr(rest);
                }
            }
            Expr::Range(r) => {
                if let Some(start) = &r.start {
                    self.simulate_expr(start);
                }
                if let Some(end) = &r.end {
                    self.simulate_expr(end);
                }
            }
            Expr::Let(l) => self.simulate_expr(&l.expr),
            Expr::Return(r) => {
                if let Some(expr) = &r.expr {
                    self.simulate_expr(expr);
                }
            }
            Expr::Break(b) => {
                if let Some(expr) = &b.expr {
                    self.simulate_expr(expr);
                }
            }
            Expr::Paren(p) => self.simulate_expr(&p.expr),
            Expr::Group(g) => self.simulate_expr(&g.expr),
            _ => {}
        }
    }
    fn conditional_outcome(&self, expr: &Expr) -> bool {
        if self.origin(expr).outcome {
            return true;
        }
        match expr {
            Expr::Let(l) => self.origin(&l.expr).outcome,
            Expr::Binary(b) => self.conditional_outcome(&b.left) || self.conditional_outcome(&b.right),
            Expr::Unary(u) => self.conditional_outcome(&u.expr),
            Expr::Paren(p) => self.conditional_outcome(&p.expr),
            Expr::Macro(m) if last(&tokens(&m.mac.path)) == "matches" => {
                fn subject(input: syn::parse::ParseStream<'_>) -> syn::Result<Expr> {
                    let expr = input.parse()?;
                    input.parse::<Token![,]>()?;
                    let _: proc_macro2::TokenStream = input.parse()?;
                    Ok(expr)
                }
                subject.parse2(m.mac.tokens.clone()).is_ok_and(|value| self.origin(&value).outcome)
            }
            _ => false,
        }
    }
    fn pattern(&mut self, pat: &Pat, guard: bool, presence_only: bool) {
        fn variants(p: &Pat, names: &Names, out: &mut Vec<String>) {
            match p {
                Pat::Path(p) => out.push(last(&names.resolve(&tokens(&p.path))).into()),
                Pat::TupleStruct(p) => out.push(last(&names.resolve(&tokens(&p.path))).into()),
                Pat::Or(p) => {
                    for p in &p.cases {
                        variants(p, names, out);
                    }
                }
                Pat::Paren(p) => variants(&p.pat, names, out),
                Pat::Reference(p) => variants(&p.pat, names, out),
                _ => out.push("catch-all".into()),
            }
        }
        let mut vs = vec![];
        variants(pat, &self.names, &mut vs);
        if presence_only {
            if vs != ["One"] {
                self.issue("absence polarity: only positive One extraction is supported in package if-let/let-else; absence decisions require an exhaustive match");
            }
            return;
        }
        if vs.iter().any(|v| v == "catch-all")
            || (guard && vs.iter().any(|v| v == "Absent" || v == "Unknown"))
            || (vs.iter().any(|v| v == "Absent") && vs.iter().any(|v| v == "Unknown"))
        {
            self.issue(
                "absence polarity: package lookup Unknown must have an explicit separate unguarded arm; catch-all/Absent collapse is forbidden",
            );
        }
    }
    fn negative_expr(&mut self, expr: &Expr, negative: bool) {
        let old = self.negative;
        self.negative = negative;
        self.visit_expr(expr);
        self.negative = old;
    }
}
impl<'ast> Visit<'ast> for Flow {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let file = File { shebang: None, attrs: vec![], items: vec![Item::Use(item.clone())] };
        self.names.aliases.extend(Names::from_file(&file).aliases);
    }
    fn visit_item_type(&mut self, item: &'ast ItemType) {
        self.names.aliases.insert(ident(&item.ident), tokens(&item.ty));
    }

    fn visit_block(&mut self, block: &'ast Block) {
        let names = self.names.clone();
        self.scopes.push(HashMap::new());
        visit::visit_block(self, block);
        self.pop_scope();
        self.names = names;
    }
    fn visit_local(&mut self, local: &'ast Local) {
        if let Some(init) = &local.init {
            if matches!(&local.pat, Pat::Ident(p) if matches!(ident(&p.ident).as_str(), "entries_truncated" | "unknown_unreadable")) {
                self.state_predicates.push(format!("producer {} = {}", tokens(&local.pat), tokens(&init.expr)));
            }
            let init_origin = self.origin(&init.expr);
            let callable = init_origin.callable.is_some();
            if callable {
                self.callable_context += 1;
            }
            self.visit_expr(&init.expr);
            if callable {
                self.callable_context -= 1;
            }
            if let Some((_, diverge)) = &init.diverge {
                if init_origin.outcome {
                    self.pattern(&local.pat, false, true);
                }
                let saved = self.bindings.clone();
                self.visit_expr(diverge);
                self.bindings = saved;
            }
            self.bind(&local.pat, init_origin);
        } else {
            self.bind(&local.pat, Origin::default());
        }
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        let state_root = self.state_depth == 0
            && matches!(expr, Expr::Binary(_) | Expr::Unary(_) | Expr::Field(_) | Expr::Path(_) | Expr::Assign(_))
            && tokens(expr)
                .split(|c: char| !is_ident_char(c))
                .any(|w| matches!(w, "entries_truncated" | "identity_incomplete" | "unknown_unreadable"));
        if state_root {
            self.state_predicates.push(tokens(expr));
            self.state_depth += 1;
        }
        let origin_here = self.origin(expr);
        if origin_here.callable.is_some() && self.callable_context == 0 {
            self.issue("tracked callable may only be invoked directly or bound to a local function value; escaping callable flow is unsupported");
        }
        if self.negative && matches!(expr, Expr::Path(_)) && origin_here.membership && origin_here.raw && self.returns_absence {
            self.issue("raw absence through a local boolean still requires completeness-carrying evidence");
        }
        if self.negative && origin_here.membership && origin_here.prefix {
            self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
        }
        match expr {
            Expr::Field(f) if self.origin(&f.base).limits => {
                self.scalar_reads.push(tokens(f));
                visit::visit_expr(self, expr);
            }
            Expr::Path(p) if accessor(last(&self.path(p))) => {
                if p.qself.is_some() || p.path.segments.len() > 1 {
                    self.scrub_paths.push(tokens(p));
                }
            }
            Expr::Path(p) if last(&self.path(p)) == "Absent" && self.file != "resolution.rs" => {
                self.issue("unauthorized literal Resolution::Absent construction; use discovered with package loss evidence");
            }
            Expr::Call(c) => {
                if self.origin(&c.func).outcome || c.args.iter().any(|arg| self.origin(arg).outcome) {
                    self.issue(
                        "absence polarity: package Resolution must be matched or locally bound; unmodeled callable/argument flow is forbidden",
                    );
                }
                if self.negative && c.args.iter().any(|arg| self.origin(arg).prefix) {
                    self.issue("unmodeled negative retained-prefix call requires CompleteSet");
                }
                if let Some(name) = self.origin(&c.func).callable {
                    if lookup(&name) {
                        // Record how the callee was reached (call spelling, local binding source,
                        // resolved import path) so an indirect call is not confused with a direct one.
                        let spelled = tokens(&c.func);
                        let mut chain = vec![spelled.clone()];
                        let mut reached = spelled.clone();
                        if self.bindings.contains_key(&spelled)
                            && let Some(source) = self.origin(&c.func).source
                        {
                            chain.push(format!("local binding of {source}"));
                            reached = source;
                        }
                        chain.push(format!("resolves to {}", self.names.resolve(&reached)));
                        self.call_paths.push(format!("{name}: {}", chain.join(" -> ")));
                        self.calls.push(name);
                    } else if accessor(&name) {
                        self.accessors.push(name);
                    } else if name == "canonical"
                        && !(self.file == "package.rs" && matches!(self.function.as_str(), "load_archive" | "glossary_part" | "canonical_entry"))
                    {
                        self.issue("canonical is an internal presence-only helper; calls outside the contracted package lookup/assembly implementations are forbidden");
                    }
                }
                if let Expr::Path(p) = c.func.as_ref()
                    && last(&self.path(p)) == "discovered"
                {
                    if (self.file != "package.rs" || self.function != "load_archive")
                        && matches!(c.args.iter().nth(1), Some(Expr::Lit(ExprLit {lit: Lit::Bool(b), ..})) if b.value)
                    {
                        self.issue("literal true is not package completeness evidence");
                    }
                    if self.file == "package.rs" && lookup(&self.function) {
                        let complete = c.args.iter().nth(1).map(tokens).unwrap_or_default();
                        if complete != "! pkg . entries_truncated && ! pkg . identity_incomplete" {
                            self.issue("lookup discovered completeness must consult both package entry-loss states");
                        }
                    }
                }
                self.callable_context += 1;
                self.visit_expr(&c.func);
                self.callable_context -= 1;
                for arg in &c.args {
                    let origin = self.origin(arg);
                    if origin.prefix && origin.membership {
                        self.issue("unmodeled retained-membership callable flow requires CompleteSet");
                    }
                    self.visit_expr(arg);
                }
            }
            Expr::MethodCall(m) => {
                let origin = self.origin(&m.receiver);
                let method = ident(&m.method);
                if origin.prefix && origin.membership && !matches!(method.as_str(), "is_none" | "is_some" | "is_some_and") {
                    self.issue("unmodeled retained-membership method transform requires CompleteSet");
                }
                if accessor(&method) {
                    self.accessors.push(method.clone());
                }
                if origin.prefix
                    && ((self.negative && matches!(method.as_str(), "contains" | "contains_key" | "any" | "is_some" | "is_some_and"))
                        || method == "is_none")
                {
                    self.issue("negative retained-prefix membership requires CompleteSet, regardless of contract or local binding");
                }
                if !self.negative && method != "is_none" && (origin.prefix || origin.raw) && matches!(method.as_str(), "contains" | "contains_key") {
                    self.positive_membership.push(tokens(&m.receiver).replace(' ', ""));
                }
                if origin.outcome {
                    self.issue("unsupported package Resolution operation; match One/Absent/Unknown/Ambiguous explicitly");
                }
                if self.returns_absence
                    && origin.raw
                    && ((self.negative && matches!(method.as_str(), "any" | "contains" | "contains_key"))
                        || matches!(method.as_str(), "is_none" | "all"))
                    && !(self.file == "package.rs" && self.function == "canonical")
                    && !(self.file == "lib.rs"
                        && self.function == "note_sources_complete"
                        && !self.negative
                        && method == "all"
                        && tokens(m).starts_with("pkg . entries . iter () . filter (| e | ! e . is_dir) . all ("))
                    && !matches!(
                        tokens(m).as_str(),
                        "pkg . rels . iter () . any (| rp | rp . incomplete)"
                            | "pkg . rels . iter () . any (| rp | rp . name . eq_ignore_ascii_case (\"_rels/.rels\") && rp . incomplete)"
                            | "entries . iter () . any (| e | e . name . eq_ignore_ascii_case (\"[Content_Types].xml\") && e . content_unavailable)"
                            | "entries . iter () . any (| e | e . name . eq_ignore_ascii_case (& want) && e . content_unavailable)"
                    )
                {
                    if let RawOrigin::Known(source) = &origin.raw_origin {
                        self.issue(&format!(
                            "raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness (raw origin: {source})"
                        ));
                    } else {
                        self.issue("raw absence requires completeness-carrying input/result; an observation contract cannot establish raw membership completeness");
                    }
                }
                visit::visit_expr(self, expr);
            }
            Expr::Match(m) => {
                let scrutinee = self.origin(&m.expr);
                if scrutinee.outcome {
                    let patterns = m.arms.iter().map(|a| self.names.resolve(&tokens(&a.pat))).collect::<Vec<_>>().join(" ");
                    if ["One", "Absent", "Unknown", "Ambiguous"].iter().any(|v| !patterns.split(|c: char| !is_ident_char(c)).any(|w| w == *v)) {
                        self.issue("package Resolution match must explicitly cover One, Absent, Unknown and Ambiguous");
                    }
                    for arm in &m.arms {
                        self.pattern(&arm.pat, arm.guard.is_some(), false);
                    }
                }
                // A match on a retained membership bool is an absence-polarity spelling.
                // Require CompleteSet instead of guessing how arbitrary arm bodies use false.
                if scrutinee.prefix && scrutinee.membership {
                    self.issue("boolean membership match on retained prefix requires CompleteSet");
                }
                self.visit_expr(&m.expr);
                let mut base = self.bindings.clone();
                let mut arm_bindings = Vec::with_capacity(m.arms.len());
                for arm in &m.arms {
                    self.bindings = base.clone();
                    self.scopes.push(HashMap::new());
                    self.visit_pat(&arm.pat);
                    self.bind(&arm.pat, scrutinee.clone());
                    if let Some((_, guard)) = &arm.guard {
                        self.visit_expr(guard);
                        // A failing guard's assignments survive into later arms.
                        base = join_bindings(&[base, self.bindings.clone()]);
                    }
                    self.visit_expr(&arm.body);
                    self.pop_scope();
                    arm_bindings.push(self.bindings.clone());
                }
                if !arm_bindings.is_empty() {
                    self.bindings = join_bindings(&arm_bindings);
                }
            }
            Expr::If(i) => {
                let cond = self.origin(&i.cond);
                if i.else_branch.is_some() && cond.prefix && cond.membership {
                    self.issue("unmodeled retained-membership if/else polarity requires CompleteSet");
                }
                if i.else_branch.is_some() && self.conditional_outcome(&i.cond) {
                    self.issue("absence polarity: package lookup if-let/matches else collapse is unsupported; use explicit Resolution arms");
                }
                self.visit_expr(&i.cond);
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                self.bind_cond_lets(&i.cond);
                self.visit_block(&i.then_branch);
                self.pop_scope();
                let then_bindings = self.bindings.clone();
                self.bindings = base.clone();
                let else_bindings = if let Some((_, else_expr)) = &i.else_branch {
                    self.visit_expr(else_expr);
                    self.bindings.clone()
                } else {
                    base
                };
                self.bindings = join_bindings(&[then_bindings, else_bindings]);
            }
            Expr::While(w) => {
                self.visit_expr(&w.cond);
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                self.bind_cond_lets(&w.cond);
                self.visit_block(&w.body);
                self.pop_scope();
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::ForLoop(f) => {
                self.visit_expr(&f.expr);
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                self.visit_pat(&f.pat);
                self.bind(&f.pat, Origin::default());
                self.visit_block(&f.body);
                self.pop_scope();
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Loop(l) => {
                let base = self.bindings.clone();
                self.visit_block(&l.body);
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Closure(c) => {
                let base = self.bindings.clone();
                self.scopes.push(HashMap::new());
                for input in &c.inputs {
                    self.visit_pat(input);
                    self.bind(input, Origin::default());
                }
                self.visit_expr(&c.body);
                self.pop_scope();
                self.bindings = join_bindings(&[base, self.bindings.clone()]);
            }
            Expr::Let(l) => {
                if self.origin(&l.expr).outcome {
                    self.pattern(&l.pat, false, true);
                }
                visit::visit_expr(self, expr);
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => self.negative_expr(&u.expr, true),
            Expr::Binary(b) => {
                let membership = |e: &Expr| {
                    let value = self.origin(e);
                    value.membership && (value.prefix || (self.returns_absence && value.raw))
                };
                let left_member = membership(&b.left);
                let right_member = membership(&b.right);
                let boolean = |e: &Expr| match e {
                    Expr::Lit(ExprLit { lit: Lit::Bool(v), .. }) => Some(v.value),
                    _ => None,
                };
                let value = if left_member {
                    boolean(&b.right)
                } else if right_member {
                    boolean(&b.left)
                } else {
                    None
                };
                if let Some(value) = value {
                    let negative = (matches!(b.op, BinOp::Eq(_)) && !value) || (matches!(b.op, BinOp::Ne(_)) && value);
                    if matches!(b.op, BinOp::Eq(_) | BinOp::Ne(_)) {
                        self.negative_expr(&b.left, self.negative || negative);
                        self.negative_expr(&b.right, self.negative || negative);
                    } else {
                        self.issue("unmodeled membership boolean transform requires CompleteSet");
                    }
                } else if (left_member || right_member) && !matches!(b.op, BinOp::And(_) | BinOp::Or(_)) {
                    self.issue("unmodeled membership boolean comparison requires CompleteSet");
                } else if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) {
                    self.visit_expr(&b.left);
                    let base = self.bindings.clone();
                    if matches!(b.op, BinOp::And(_)) {
                        self.scopes.push(HashMap::new());
                        self.bind_cond_lets(&b.left);
                        self.visit_expr(&b.right);
                        self.pop_scope();
                    } else {
                        self.visit_expr(&b.right);
                    }
                    self.bindings = join_bindings(&[base, self.bindings.clone()]);
                } else {
                    visit::visit_expr(self, expr);
                }
            }
            Expr::Macro(m) => {
                let name = tokens(&m.mac.path);
                match last(&name) {
                    "matches" => {
                        struct MatchInput {
                            expr: Expr,
                            pat: Pat,
                            guard: Option<Expr>,
                        }
                        impl syn::parse::Parse for MatchInput {
                            fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
                                let expr = input.parse()?;
                                input.parse::<Token![,]>()?;
                                let pat = Pat::parse_multi_with_leading_vert(input)?;
                                let guard = if input.peek(Token![if]) {
                                    input.parse::<Token![if]>()?;
                                    Some(input.parse()?)
                                } else {
                                    None
                                };
                                if input.peek(Token![,]) {
                                    input.parse::<Token![,]>()?;
                                }
                                Ok(Self { expr, pat, guard })
                            }
                        }
                        if let Ok(m) = syn::parse2::<MatchInput>(m.mac.tokens.clone()) {
                            if self.origin(&m.expr).outcome {
                                self.pattern(&m.pat, m.guard.is_some(), false);
                            }
                            let negative = tokens(&m.pat) != "true" && self.origin(&m.expr).membership;
                            self.negative_expr(&m.expr, self.negative || negative);
                            if let Some(g) = m.guard {
                                self.visit_expr(&g);
                            }
                        }
                    }
                    "format" | "debug_assert" => {
                        if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(m.mac.tokens.clone()) {
                            for arg in args {
                                self.visit_expr(&arg);
                            }
                        }
                    }
                    "vec" => {
                        let ts = &m.mac.tokens;
                        if let Ok(repeat) = syn::parse2::<ExprRepeat>(quote::quote!([#ts])) {
                            self.visit_expr(&repeat.expr);
                            self.visit_expr(&repeat.len);
                        } else if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(ts.clone()) {
                            for arg in args {
                                self.visit_expr(&arg);
                            }
                        }
                    }
                    _ => {} // Syntax recognition rejects all other expression macros.
                }
            }
            Expr::Assign(a) => {
                let next = self.origin(&a.right);
                self.visit_expr(&a.right);
                if let Some(p) = assign_target_path(&a.left) {
                    self.apply_assign(p, next, true);
                } else {
                    self.visit_expr(&a.left);
                }
            }
            _ => visit::visit_expr(self, expr),
        }
        if state_root {
            self.state_depth -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze_fn(code: &str) -> Vec<String> {
        let item: ItemFn = syn::parse_str(code).unwrap();
        let names = Names::default();
        let value = analyze(&item.sig, &item.block, &names, "package.rs", "");
        value["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn nested_assignment_retains_outer_raw_provenance() {
        let issues = analyze_fn(
            "fn f(entries: &[Entry], name: &str) -> bool { let mut items: &[Entry] = &[]; { items = entries; } !items.iter().any(|e| e.name == name) }",
        );
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue: {issues:?}");
    }

    #[test]
    fn nested_shadowing_restores_outer_binding() {
        let issues = analyze_fn(
            "fn f(entries: &[Entry], name: &str) -> bool { let items = entries; { let items: &[Entry] = &[]; let _ = items; } !items.iter().any(|e| e.name == name) }",
        );
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue: {issues:?}");
    }

    #[test]
    fn nested_assignment_before_shadowing_retains_outer_raw_provenance() {
        let issues = analyze_fn(
            "fn f(entries: &[Entry], name: &str) -> bool { let mut items: &[Entry] = &[]; { items = entries; let items: &[Entry] = &[]; let _ = items; } !items.iter().any(|e| e.name == name) }",
        );
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue: {issues:?}");
    }

    #[test]
    fn raw_iterator_all_absence_is_rejected() {
        let issues = analyze_fn("fn f(entries: &[Entry], name: &str) -> bool { entries.iter().all(|e| e.name != name) }");
        assert!(issues.iter().any(|i| i.contains("raw absence")), "expected raw absence issue for Iterator::all: {issues:?}");
    }

    #[test]
    fn longer_self_type_does_not_fabricate_absence_return() {
        let item: ItemFn =
            syn::parse_str("fn f(entries: &[Entry], name: &str) -> SelfScalar { let _ = !entries.iter().any(|e| e.name == name); 0 }").unwrap();
        let value = analyze(&item.sig, &item.block, &Names::default(), "resolution.rs", "Resolution < T >");
        assert!(value["issues"].as_array().unwrap().is_empty(), "unexpected issues: {value:?}");
    }

    #[test]
    fn unicode_combining_mark_type_does_not_fabricate_raw_or_resolution() {
        let raw_issues = analyze_fn("fn f(entries: &[Entry\u{0301}], name: &str) -> bool { !entries.iter().any(|e| e.name == name) }");
        assert!(raw_issues.is_empty(), "unexpected raw issues for Entry\\u{{0301}}: {raw_issues:?}");
        let res_issues = analyze_fn(
            "fn f(value: Resolution\u{0301}) -> bool { match value { Resolution\u{0301}::One(_) => false, Resolution\u{0301}::Absent | Resolution\u{0301}::Unknown(_) => true, Resolution\u{0301}::Ambiguous(_) => false } }",
        );
        assert!(res_issues.is_empty(), "unexpected resolution issues for Resolution\\u{{0301}}: {res_issues:?}");
    }

    #[test]
    fn raw_slice_alias_records_distinct_raw_origin() {
        let direct = analyze_fn("fn f(entries: &[Entry], name: &str) -> bool { !entries.iter().any(|e| e.name == name) }");
        let file: File = syn::parse_str(
            "type HiddenEntries = [Entry]; fn f(entries: &HiddenEntries, name: &str) -> bool { !entries.iter().any(|e| e.name == name) }",
        )
        .unwrap();
        let names = Names::from_file(&file);
        let Item::Fn(item) = &file.items[1] else { panic!("expected fn") };
        let value = analyze(&item.sig, &item.block, &names, "package.rs", "");
        let aliased: Vec<String> = value["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_ne!(direct, aliased);
        assert!(aliased.iter().any(|i| i.contains("HiddenEntries -> resolves to & [Entry]")), "expected alias provenance: {aliased:?}");
    }

    fn analyze_file_last_fn(code: &str) -> Vec<String> {
        let file: File = syn::parse_str(code).unwrap();
        let names = Names::from_file(&file);
        let Some(Item::Fn(item)) = file.items.last() else { panic!("expected trailing fn") };
        let value = analyze(&item.sig, &item.block, &names, "package.rs", "");
        value["issues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn reassignment_updates_raw_origin_and_drops_stale_provenance() {
        let to_direct = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let mut items = alias; items = direct; !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(to_direct.len(), 1);
        assert!(to_direct[0].ends_with("(raw origin: & [Entry])"), "expected direct origin after reassignment: {to_direct:?}");

        let paren_to_direct = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let mut items = alias; (items) = direct; !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(paren_to_direct, to_direct);

        let mut_param_to_direct = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(mut entries: &HiddenEntries, direct: &[Entry], name: &str) -> bool { entries = direct; !entries.iter().any(|e| e.name == name) }",
        );
        assert_eq!(mut_param_to_direct, to_direct);

        let to_alias = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(direct: &[Entry], alias: &HiddenEntries, name: &str) -> bool { let mut items = direct; items = alias; !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(to_alias.len(), 1);
        assert!(
            to_alias[0].ends_with("(raw origin: & HiddenEntries -> resolves to & [Entry])"),
            "expected alias origin after reassignment: {to_alias:?}"
        );

        let to_unclassified = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, name: &str) -> bool { let mut items = alias; items = &[]; !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(to_unclassified.len(), 1);
        assert!(to_unclassified[0].contains("raw absence"), "expected raw absence rejection: {to_unclassified:?}");
        assert!(!to_unclassified[0].contains("raw origin:"), "unclassified reassignment must not carry stale raw origin: {to_unclassified:?}");
    }

    #[test]
    fn shadowing_and_alias_chains_track_consumed_origin() {
        let shadowed = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let items = alias; let items = direct; !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(shadowed.len(), 1);
        assert!(shadowed[0].ends_with("(raw origin: & [Entry])"), "expected shadowed direct origin: {shadowed:?}");

        let nested_shadow = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let items = alias; { let items = direct; let _ = !items.iter().any(|e| e.name == name); } !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(nested_shadow.len(), 2);
        assert!(nested_shadow[0].ends_with("(raw origin: & [Entry])"), "expected inner shadow direct origin: {nested_shadow:?}");
        assert!(
            nested_shadow[1].ends_with("(raw origin: & HiddenEntries -> resolves to & [Entry])"),
            "expected outer alias origin restored: {nested_shadow:?}"
        );

        let chain_unchanged_copy = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let mut a = alias; let b = a; a = direct; let _ = !b.iter().any(|e| e.name == name); !a.iter().any(|e| e.name == name) }",
        );
        assert_eq!(chain_unchanged_copy.len(), 2);
        assert!(
            chain_unchanged_copy[0].ends_with("(raw origin: & HiddenEntries -> resolves to & [Entry])"),
            "b still holds alias: {chain_unchanged_copy:?}"
        );
        assert!(chain_unchanged_copy[1].ends_with("(raw origin: & [Entry])"), "a now holds direct: {chain_unchanged_copy:?}");

        let chain_after_overwrite = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let mut a = alias; a = direct; let b = a; !b.iter().any(|e| e.name == name) }",
        );
        assert_eq!(chain_after_overwrite.len(), 1);
        assert!(chain_after_overwrite[0].ends_with("(raw origin: & [Entry])"), "b copied post-overwrite a: {chain_after_overwrite:?}");

        let chain_unclassified = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, name: &str) -> bool { let a = alias; let mut b = a; b = &[]; let c = b; !c.iter().any(|e| e.name == name) }",
        );
        assert_eq!(chain_unclassified.len(), 1);
        assert!(chain_unclassified[0].contains("raw absence") && !chain_unclassified[0].contains("raw origin:"), "{chain_unclassified:?}");

        let block_reassigned = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let items = { let mut x = alias; x = direct; x }; !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(block_reassigned.len(), 1);
        assert!(block_reassigned[0].ends_with("(raw origin: & [Entry])"), "block expression must reflect reassignment: {block_reassigned:?}");

        let block_saved_before_mutate = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let mut outer = alias; let y = { let saved = outer; outer = direct; saved }; let _ = !y.iter().any(|e| e.name == name); !outer.iter().any(|e| e.name == name) }",
        );
        assert_eq!(block_saved_before_mutate.len(), 2);
        assert!(
            block_saved_before_mutate[0].ends_with("(raw origin: & HiddenEntries -> resolves to & [Entry])"),
            "saved pre-mutation origin: {block_saved_before_mutate:?}"
        );
        assert!(block_saved_before_mutate[1].ends_with("(raw origin: & [Entry])"), "post-mutation outer: {block_saved_before_mutate:?}");
    }

    #[test]
    fn conditional_and_loop_reassignment_merges_to_unknown() {
        for code in [
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items = alias; if cond { items = direct; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items = direct; if cond { items = alias; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, cond: bool, name: &str) -> bool { let mut items: &[Entry] = &[]; if cond { items = alias; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items: &[Entry] = &[]; if cond { items = alias; } else { items = direct; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let items = if cond { alias } else { direct }; !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], tag: u8, name: &str) -> bool { let mut items = alias; match tag { 0 => { items = direct; } _ => {} } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items = alias; while cond { items = direct; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], name: &str) -> bool { let mut items = alias; for _ in 0..1 { items = direct; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], done: bool, name: &str) -> bool { let mut items = alias; loop { if done { break; } items = direct; break; } !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items = alias; let _ = cond && { items = direct; true }; !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items = alias; let _ = cond || { items = direct; true }; !items.iter().any(|e| e.name == name) }",
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], tag: u8, name: &str) -> bool { let mut items = alias; match tag { 0 if { items = direct; false } => false, _ => !items.iter().any(|e| e.name == name) } }",
        ] {
            let issues = analyze_file_last_fn(code);
            assert_eq!(issues.len(), 1, "expected 1 issue for {code}: {issues:?}");
            assert!(issues[0].contains("raw absence"), "expected raw absence rejection for {code}: {issues:?}");
            assert!(!issues[0].contains("raw origin:"), "branch join must not claim specific raw origin for {code}: {issues:?}");
        }

        // Else branch must not inherit reassignment from the then branch.
        let else_isolated = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(alias: &HiddenEntries, direct: &[Entry], cond: bool, name: &str) -> bool { let mut items = alias; if cond { items = direct; } else { let _ = !items.iter().any(|e| e.name == name); } !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(else_isolated.len(), 2);
        assert!(
            else_isolated[0].ends_with("(raw origin: & HiddenEntries -> resolves to & [Entry])"),
            "else branch must retain pre-if alias origin: {else_isolated:?}"
        );
        assert!(!else_isolated[1].contains("raw origin:"), "post-if join must be unknown: {else_isolated:?}");

        // Agreeing branches keep their shared specific origin.
        let agreeing = analyze_file_last_fn(
            "type HiddenEntries = [Entry]; fn f(a: &HiddenEntries, b: &HiddenEntries, cond: bool, name: &str) -> bool { let mut items: &[Entry] = &[]; if cond { items = a; } else { items = b; } !items.iter().any(|e| e.name == name) }",
        );
        assert_eq!(agreeing.len(), 1);
        assert!(agreeing[0].ends_with("(raw origin: & HiddenEntries -> resolves to & [Entry])"), "{agreeing:?}");
    }
}
