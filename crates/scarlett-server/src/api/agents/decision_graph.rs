use quote::ToTokens;
use syn::{spanned::Spanned, visit::{self, Visit}};
use super::{BTreeMap, BTreeSet, Document, FsError, Index, MAX_FACTS, Options};

const MAX_CALLS: usize = 64;

struct Call {
    name: String,
    line: usize,
    dynamic: bool,
    arguments: String,
}

pub(super) struct Node {
    pub file: usize,
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub test: bool,
    calls: Vec<Call>,
    assertions: Vec<String>,
    incomplete: bool,
}

pub(super) fn narrow(text: &str, max: usize) -> &str {
    text.get(..text.floor_char_boundary(max)).map_or(text, |prefix| prefix)
}

impl Node {
    fn record(&mut self, name: String, span: proc_macro2::Span, dynamic: bool, args: impl ToTokens) {
        if self.calls.len() >= MAX_CALLS { self.incomplete = true; return; }
        let arguments = if args.span().end().line.saturating_sub(args.span().start().line) > 4 {
            "…".to_owned()
        } else {
            narrow(&args.to_token_stream().to_string(), 100).to_owned()
        };
        self.calls.push(Call { name, line: span.start().line, dynamic, arguments });
    }
}

impl<'ast> Visit<'ast> for Node {
    fn visit_item(&mut self, _: &'ast syn::Item) {}

    fn visit_expr_call(&mut self, expr: &'ast syn::ExprCall) {
        let (name, dynamic) = match expr.func.as_ref() {
            syn::Expr::Path(path) => (path.path.to_token_stream().to_string().replace(' ', ""),
                path.qself.is_some() || path.path.segments.len() != 1),
            _ => ("indirect call".to_owned(), true),
        };
        self.record(name, expr.span(), dynamic, &expr.args);
        visit::visit_expr_call(self, expr);
    }

    fn visit_expr_method_call(&mut self, expr: &'ast syn::ExprMethodCall) {
        self.record(expr.method.to_string(), expr.method.span(), true, &expr.args);
        visit::visit_expr_method_call(self, expr);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let Some(name) = mac.path.segments.last().map(|s| s.ident.to_string()) else { return; };
        if name.starts_with("assert") || name.starts_with("debug_assert") || name == "ensure" {
            if self.assertions.len() < 8 {
                self.assertions.push(narrow(&mac.to_token_stream().to_string(), 180).to_owned());
            }
            if let Ok(args) = mac.parse_body_with(syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated) {
                for arg in &args { self.visit_expr(arg); }
            } else { self.incomplete = true; }
        } else {
            self.record(format!("{name}!"), mac.span(), true, &mac.tokens);
        }
    }
}

struct Collector<'a> {
    file: usize,
    nodes: &'a mut Vec<Node>,
    overflow: bool,
}

impl Collector<'_> {
    fn function(&mut self, sig: &syn::Signature, attrs: &[syn::Attribute], block: &syn::Block) {
        if self.nodes.len() == MAX_FACTS { self.overflow = true; return; }
        let test = attrs.iter().any(|attr| attr.path().segments.last().is_some_and(|s| s.ident == "test"));
        let mut node = Node {
            file: self.file, name: sig.ident.to_string(), start: sig.ident.span().start().line,
            end: block.brace_token.span.close().end().line, test,
            signature: narrow(&sig.to_token_stream().to_string(), 200).to_owned(),
            calls: Vec::new(), assertions: Vec::new(), incomplete: false,
        };
        node.visit_block(block);
        self.nodes.push(node);
    }
}

impl<'ast> Visit<'ast> for Collector<'_> {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) { self.function(&f.sig, &f.attrs, &f.block); }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) { self.function(&f.sig, &f.attrs, &f.block); }
    fn visit_block(&mut self, _: &'ast syn::Block) {}
}

pub(super) fn analyze(file: usize, doc: &mut Document, options: &Options, nodes: &mut Vec<Node>) -> Result<(), FsError> {
    if doc.body.len() > 512 * 1024 || !bounded_syntax(&doc.body) {
        doc.parse_failed = true;
        return Ok(());
    }
    let Ok(parsed) = syn::parse_file(&doc.body) else { doc.parse_failed = true; return Ok(()); };
    let mut collector = Collector { file, nodes, overflow: false };
    collector.visit_file(&parsed);
    if collector.overflow { return Err(FsError::Limit); }
    let (symbol, structural) = super::super::structural::locations(
        &parsed, options.symbol_name.as_deref(), options.structural_pattern.as_deref(),
    );
    doc.symbol = symbol;
    doc.structural = structural;
    Ok(())
}

fn bounded_syntax(text: &str) -> bool {
    let mut depth = 0_usize;
    let mut operators = 0_usize;
    for byte in text.bytes() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b';' | b',' => operators = 0,
            b'.' | b'!' | b'+' | b'-' | b'*' | b'&' | b'|' | b'<' | b'>' | b'?' => operators += 1,
            _ => {}
        }
        if depth > 64 || operators > 192 { return false; }
    }
    true
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Edges {
    callers: BTreeSet<String>,
    dependencies: BTreeSet<String>,
    effects: BTreeSet<String>,
    invariants: BTreeSet<String>,
    tests: BTreeSet<String>,
    counterexamples: BTreeSet<String>,
    unresolved: BTreeSet<String>,
}

impl Edges {
    pub fn unknown(&mut self, reason: &str) { self.unresolved.insert(reason.to_owned()); }
}

fn effect(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    [
        ("reservation", &["reserv", "hold_funds"][..]),
        ("settlement", &["settle", "bill", "charge", "refund", "debit"]),
        ("recovery", &["recover", "restart", "resume", "replay", "restore"]),
        ("external write", &["publish", "send", "push", "write", "insert", "execute", "commit", "persist", "update"]),
    ].into_iter().find_map(|(label, words)| words.iter().any(|word| lower.contains(word)).then_some(label))
}

pub(super) struct Graph<'a> {
    index: &'a Index,
    names: BTreeMap<&'a str, Vec<usize>>,
    reverse: BTreeMap<&'a str, Vec<usize>>,
}

impl<'a> Graph<'a> {
    pub fn new(index: &'a Index) -> Self {
        let mut graph = Self { index, names: BTreeMap::new(), reverse: BTreeMap::new() };
        for (id, node) in index.nodes.iter().enumerate() {
            graph.names.entry(&node.name).or_default().push(id);
            for call in &node.calls {
                graph.reverse.entry(&call.name).or_default().push(id);
            }
        }
        graph
    }

    fn target(&self, call: &Call) -> Option<usize> {
        if call.dynamic { return None; }
        match self.names.get(call.name.as_str())?.as_slice() {
            [target] => Some(*target),
            _ => None,
        }
    }

    pub fn related(&self, roots: &BTreeSet<usize>) -> BTreeSet<usize> {
        let mut seen = roots.clone();
        let mut frontier = roots.clone();
        for _ in 0..4 {
            let mut next = BTreeSet::new();
            for id in frontier.iter().take(128) {
                let Some(node) = self.index.nodes.get(*id) else { continue; };
                for target in node.calls.iter().filter_map(|call| self.target(call)) {
                    if seen.insert(target) { next.insert(target); }
                }
                if roots.contains(id) && let Some(parents) = self.reverse.get(node.name.as_str()) {
                    for parent in parents.iter().take(64) {
                        if seen.insert(*parent) { next.insert(*parent); }
                    }
                }
            }
            frontier = next;
            if frontier.is_empty() { break; }
        }
        seen
    }

    fn location(&self, node: &Node) -> String {
        let path = &self.index.docs[node.file].path;
        format!("{path}:{} {}", node.start, node.name)
    }

    pub fn edges(&self, node: &Node) -> Edges {
        let mut edges = Edges::default();
        if let Some(parents) = self.reverse.get(node.name.as_str()) {
            for id in parents.iter().take(8) {
                let parent = &self.index.nodes[*id];
                let location = self.location(parent);
                edges.callers.insert(format!("candidate: {location}"));
                if parent.test { edges.tests.insert(location); }
            }
            if parents.len() > 8 { edges.unresolved.insert("unknown: additional callers".into()); }
        }
        if node.test { edges.tests.insert(self.location(node)); }
        for assertion in &node.assertions { edges.invariants.insert(assertion.clone()); }
        for call in node.calls.iter().take(12) {
            let site = format!("{}:{} {}({})", self.index.docs[node.file].path, call.line, narrow(&call.name, 100), call.arguments);
            if let Some(kind) = effect(&call.name) { edges.effects.insert(format!("possible {kind}: {site}")); }
            if let Some(id) = self.target(call) {
                edges.dependencies.insert(format!("{site} → candidate {}", self.location(&self.index.nodes[id])));
            } else {
                edges.unresolved.insert(format!("unknown: {site}"));
            }
        }
        if node.incomplete || node.calls.len() > 12 { edges.unresolved.insert("unknown: additional calls or macro expansion".into()); }
        if edges.effects.iter().any(|s| s.contains("settlement") || s.contains("external write")) {
            edges.counterexamples.insert("Hypothesis to test: an interrupted write succeeds, then recovery repeats it before recording completion.".into());
        }
        edges
    }
}
