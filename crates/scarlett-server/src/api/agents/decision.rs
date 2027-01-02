use axum::{http::{HeaderMap, StatusCode}, response::Response};
use scarlett_runtime::session_runtime::{workspace_fs::{Checkout, FsError, WorkspacePath}, workspace_scope::WorkspaceScope};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use super::super::{ProjectReads, native_json};
use crate::units::{contract::agent_api::stored_scope::StoredScope, request_auth::RequestAuth, workspaces::registrations};

#[path = "decision_graph.rs"]
mod graph;
#[path = "decision_context.rs"]
mod context;
#[path = "decision_store.rs"]
mod store;
#[path = "decision_comparison.rs"]
mod comparison;

const MAX_RESULTS: usize = 24;
const MAX_FACTS: usize = 8192;
const MAX_FILES: usize = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Observation {
    call_id: String,
    tool: String,
    arguments: String,
    result: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    pattern: String,
    #[serde(default)]
    path: String,
    symbol_name: Option<String>,
    structural_pattern: Option<String>,
    context_bytes: Option<usize>,
    max_count: Option<usize>,
    case_sensitive: Option<bool>,
    #[serde(default)]
    mandatory_paths: BTreeSet<String>,
    #[serde(default)]
    open_decisions: Vec<String>,
    #[serde(default)]
    observations: Vec<Observation>,
    contract: Option<String>,
    #[serde(default)]
    weights: context::Weights,
    min_gain: Option<u32>,
    evidence_ref: Option<String>,
    #[serde(default)]
    offset: usize,
    feedback: Option<store::Feedback>,
    comparison: Option<comparison::Trial>,
}

impl Options {
    fn parse(data: Value) -> Result<Self, &'static str> {
        let mut options: Self = serde_json::from_value(data).map_err(|_| "Invalid decision search options")?;
        if options.pattern.trim().is_empty() || options.pattern.len() > 1000
            || options.pattern.contains('\0') || options.path.len() > 2048
            || options.contract.as_ref().is_some_and(|v| v.len() > 2048)
            || options.open_decisions.len() > 8 || options.open_decisions.iter().any(|v| v.len() > 256)
            || options.mandatory_paths.len() > 8 || options.max_count == Some(0)
            || !matches!(options.context_bytes, None | Some(2048..=45056))
            || options.min_gain.is_some_and(|v| v > 100) || !options.weights.valid()
        {
            return Err("Invalid decision search bounds");
        }
        let mut ids = BTreeSet::new();
        if options.observations.len() > 8 || options.observations.iter().any(|pair| {
            pair.call_id.trim().is_empty() || pair.call_id.len() > 128 || !ids.insert(&pair.call_id)
                || pair.tool.trim().is_empty() || pair.tool.len() > 128 || pair.arguments.len() > 1024
                || pair.result.is_empty() || pair.result.len() > 256 * 1024 || pair.result.contains('\0')
        }) { return Err("Invalid or repeated tool observation"); }
        for path in &options.mandatory_paths {
            if !WorkspacePath::parse(path).is_ok_and(|p| !p.as_str().is_empty() && p.as_str() == path) {
                return Err("Mandatory paths must be relative file paths");
            }
        }
        if let Some(symbol) = options.symbol_name.as_deref() {
            if symbol.len() > 256 || syn::parse_str::<syn::Ident>(symbol).is_err() {
                return Err("Symbol must be a Rust identifier");
            }
        } else if syn::parse_str::<syn::Ident>(&options.pattern).is_ok() {
            options.symbol_name = Some(options.pattern.clone());
        }
        if let Some(pattern) = options.structural_pattern.as_deref()
            && (pattern.len() > 1000 || syn::parse_str::<syn::Item>(pattern).is_err())
        {
            return Err("Structural pattern must be a Rust item");
        }
        let actions = [options.evidence_ref.is_some(), options.feedback.is_some(), options.comparison.is_some()];
        if actions.into_iter().filter(|v| *v).count() > 1
            || options.evidence_ref.as_deref().is_some_and(|v| !store::digest_valid(v))
            || (options.evidence_ref.is_none() && options.offset != 0)
        {
            return Err("Invalid decision action or reference");
        }
        Ok(options)
    }
}

struct Document {
    path: String,
    body: String,
    hits: Vec<usize>,
    symbol: Option<usize>,
    structural: Option<usize>,
    similarity: u32,
    best_line: usize,
    parse_failed: bool,
}

pub(super) struct Index {
    options: Options,
    selection: super::Query,
    docs: Vec<Document>,
    nodes: Vec<graph::Node>,
    terms: BTreeSet<String>,
    started: std::time::Instant,
}

fn terms(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|part| part.len() > 2 && part.len() <= 96)
        .map(str::to_lowercase).filter(|word| !matches!(word.as_str(), "the" | "for" | "and" | "with" | "without" | "from" | "change"))
}

fn similarity(query: &BTreeSet<String>, line: &str) -> u32 {
    if query.is_empty() { return 0; }
    let words = terms(line).take(128).collect::<BTreeSet<_>>();
    let common = query.intersection(&words).count();
    if common == 0 { return 0; }
    let cosine = (common as f64) / ((query.len() * words.len()) as f64).sqrt();
    (cosine * 100.0).round() as u32
}

impl Index {
    fn new(options: Options) -> Result<Self, &'static str> {
        let selection = super::parse("search_content", &json!({
            "pattern":options.pattern, "literal":true, "path":options.path,
            "caseSensitive":options.case_sensitive.unwrap_or(true)
        }))?;
        let terms = terms(&options.pattern).take(24).collect();
        Ok(Self { options, selection, docs: Vec::new(), nodes: Vec::new(), terms, started: std::time::Instant::now() })
    }

    pub(super) fn include(&self, path: &str, dir: bool) -> bool {
        let root = self.selection.root.trim_matches('/');
        let root = if root == "." { "" } else { root };
        if dir {
            return root.is_empty() || path == root || root.strip_prefix(path).is_some_and(|s| s.starts_with('/'))
                || path.strip_prefix(root).is_some_and(|s| s.starts_with('/'))
                || self.options.mandatory_paths.iter().any(|p| p.strip_prefix(path).is_some_and(|s| s.starts_with('/')));
        }
        if self.options.mandatory_paths.contains(path) { return true; }
        let relative = if root.is_empty() { path } else if path == root { "" } else {
            let Some(relative) = path.strip_prefix(root).and_then(|s| s.strip_prefix('/')) else { return false; };
            relative
        };
        self.selection.pattern.is_empty() || self.selection.pattern.is_match(relative)
    }

    pub(super) fn add(&mut self, path: &str, text: &str, regex: &regex::Regex) -> Result<(), FsError> {
        if self.docs.len() == MAX_FILES || self.started.elapsed().as_secs() >= 15 { return Err(FsError::Limit); }
        let body = scarlett_scrub::line(text);
        if body.is_empty() { return Ok(()); }
        if body.len() > 3 * 1024 * 1024 { return Err(FsError::Limit); }
        let mut doc = Document {
            path: path.to_owned(), body, hits: Vec::new(), symbol: None, structural: None,
            similarity: 0, best_line: 1, parse_failed: false,
        };
        for (n, line) in doc.body.lines().enumerate() {
            if doc.hits.len() < 64 && regex.is_match(line) { doc.hits.push(n + 1); }
            if doc.similarity < 100 {
                let score = similarity(&self.terms, line);
                if score > doc.similarity { doc.similarity = score; doc.best_line = n + 1; }
            }
        }
        if path.ends_with(".rs") {
            graph::analyze(self.docs.len(), &mut doc, &self.options, &mut self.nodes)?;
        }
        self.docs.push(doc);
        Ok(())
    }

    fn search(mut self, checkout: &Checkout, reliable: bool) -> Result<context::Package, Failure> {
        let query = super::parse("search_content", &json!({
            "pattern":self.options.pattern, "literal":true,
            "caseSensitive":self.options.case_sensitive.unwrap_or(true)
        })).map_err(Failure::Bad)?;
        super::walk(checkout, query, Some(&mut self))?;
        if self.options.mandatory_paths.iter().any(|p| !self.docs.iter().any(|d| &d.path == p)) {
            return Err(Failure::MissingMandatory);
        }
        context::assemble(checkout, self, reliable)
    }
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Bad(&'static str),
    #[error("Mandatory evidence is missing, filtered, binary or unsupported")]
    MissingMandatory,
    #[error("Mandatory evidence exceeds the context budget; increase contextBytes or narrow the contract")]
    Budget,
    #[error("Workspace or evidence not available")]
    Missing,
    #[error("Decision evidence storage unavailable")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Fs(#[from] FsError),
    #[error("Decision search could not be encoded")]
    Encoding(#[from] serde_json::Error),
}

impl Failure {
    fn response(self, headers: &HeaderMap) -> Response {
        let status = match self {
            Self::Bad(_) => StatusCode::BAD_REQUEST,
            Self::Missing => StatusCode::NOT_FOUND,
            Self::MissingMandatory => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Budget => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Fs(error) => return super::super::filesystem_failure("search_content", error, &Value::Null, headers),
            Self::Storage(_) | Self::Encoding(_) => StatusCode::SERVICE_UNAVAILABLE,
        };
        native_json(status, json!({"error": self.to_string()}), headers)
    }
}

pub(in super::super) async fn execute(
    storage: &ProjectReads, auth: &RequestAuth, stored: Option<&StoredScope>, headers: &HeaderMap,
    workspace: String, data: Value,
) -> Response {
    let scope = match stored {
        Some(s) => WorkspaceScope::new(s.org_id(), s.project_id(), s.user_id()),
        None => match auth.workspace_scope() {
            Some(scope) => scope,
            None => return Failure::Missing.response(headers),
        },
    };
    let Some(entry) = storage.sessions.registered_workspace(&workspace, &scope) else {
        return Failure::Missing.response(headers);
    };
    let options = match Options::parse(data) {
        Ok(options) => options,
        Err(message) => return Failure::Bad(message).response(headers),
    };
    let store = store::Store { pool: storage.pool.clone(), scope: scope.clone(), workspace };
    let result = registrations::read_entry(storage, &scope, entry, move |checkout| {
        let runtime = tokio::runtime::Handle::current();
        if let Some(reference) = options.evidence_ref {
            return runtime.block_on(store.read(&reference, options.offset));
        }
        if let Some(feedback) = options.feedback {
            return runtime.block_on(store.feedback(feedback));
        }
        if let Some(trial) = options.comparison {
            return runtime.block_on(store.compare(trial));
        }
        let reliable = runtime.block_on(store.reliable())?;
        let package = Index::new(options).map_err(Failure::Bad)?.search(checkout, reliable)?;
        runtime.block_on(store.save(package))
    }).await;
    match result {
        Ok(Some(Ok(body))) => native_json(StatusCode::OK, body, headers),
        Ok(Some(Err(error))) => error.response(headers),
        Ok(None) => Failure::Missing.response(headers),
        Err(error) => registrations::unavailable(headers, error),
    }
}
