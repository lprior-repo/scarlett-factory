use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use dev::session_runtime::workspace_fs::{Checkout, EntryKind, FsError};
use indexmap::IndexMap;
use rustix::io::Errno;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use super::filesystem;
use super::native_json;

const MAX_INDEXED_DOCS_PER_WORKSPACE: usize = 1024;
const MAX_TOTAL_INDEXED_DOCS: usize = 8192;
const MAX_INDEX_CONTENT_BYTES: usize = 1 << 20;
const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;

const STOPWORDS: [&str; 26] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "he", "in", "is",
    "it", "its", "of", "on", "or", "that", "the", "to", "was", "were", "will", "with",
];

#[derive(Clone)]
struct DocEntry {
    content: String,
    term_freqs: HashMap<String, usize>,
    length: usize,
}

#[derive(Default)]
struct WorkspaceIndex {
    docs: IndexMap<String, DocEntry>,
}

static INDEXES: LazyLock<Mutex<IndexMap<String, WorkspaceIndex>>> =
    LazyLock::new(|| Mutex::new(IndexMap::new()));

pub(super) struct SearchSpec {
    pub query: String,
    pub top_k: f64,
    pub min_score: f64,
}

pub(super) enum IndexRejection {
    UnsafePath,
    NotFound(String),
    TooLarge,
    WorkspaceFull,
}

fn indexes() -> std::sync::MutexGuard<'static, IndexMap<String, WorkspaceIndex>> {
    INDEXES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn tokenize(text: &str) -> Vec<String> {
    let cleaned: String = text
        .chars()
        .map(|character| {
            if character.is_alphabetic() || character.is_numeric() || character == '_' || character.is_whitespace() {
                character
            } else {
                ' '
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .filter(|token| token.chars().count() >= 2)
        .map(str::to_lowercase)
        .filter(|token| !STOPWORDS.contains(&token.as_str()))
        .collect()
}

fn bm25_score(term_frequency: usize, document_frequency: usize, total: usize, average_length: f64, length: usize) -> f64 {
    let idf = (((total as f64) - (document_frequency as f64) + 0.5) / ((document_frequency as f64) + 0.5) + 1.0).ln();
    let denominator = if average_length > 0.0 {
        (term_frequency as f64) + BM25_K1 * (1.0 - BM25_B + BM25_B * (length as f64) / average_length)
    } else {
        (term_frequency as f64) + BM25_K1
    };
    idf * ((term_frequency as f64) * (BM25_K1 + 1.0) / denominator)
}

fn line_range(content: &str, query_tokens: &[String]) -> Option<(usize, usize)> {
    let query: HashSet<&str> = query_tokens.iter().map(String::as_str).collect();
    let mut first = None;
    let mut last = None;
    for (index, line) in content.split('\n').enumerate() {
        if tokenize(line).iter().any(|token| query.contains(token.as_str())) {
            first.get_or_insert(index + 1);
            last = Some(index + 1);
        }
    }
    match (first, last) {
        (Some(first), Some(last)) => Some((first, last)),
        _ => None,
    }
}

pub(super) fn index_document(key: &str, path: &str, content: &str, checkout: &Checkout) -> Result<(), IndexRejection> {
    let resolved = checkout.resolve_path(path).map_err(|_| IndexRejection::UnsafePath)?;
    let stat = checkout.stat(&resolved).map_err(|cause| match cause {
        FsError::System(Errno::NOENT) => IndexRejection::NotFound(path.to_owned()),
        _ => IndexRejection::UnsafePath,
    })?;
    if stat.kind != EntryKind::File {
        return Err(IndexRejection::UnsafePath);
    }
    if content.len() > MAX_INDEX_CONTENT_BYTES {
        return Err(IndexRejection::TooLarge);
    }
    let tokens = tokenize(content);
    let mut term_freqs: HashMap<String, usize> = HashMap::new();
    for token in &tokens {
        *term_freqs.entry(token.clone()).or_insert(0) += 1;
    }
    let entry = DocEntry { content: content.to_owned(), term_freqs, length: tokens.len() };
    let mut indexes = indexes();
    let workspace = indexes.entry(key.to_owned()).or_default();
    if workspace.docs.len() >= MAX_INDEXED_DOCS_PER_WORKSPACE && !workspace.docs.contains_key(path) {
        return Err(IndexRejection::WorkspaceFull);
    }
    workspace.docs.insert(path.to_owned(), entry);
    let mut total: usize = indexes.values().map(|workspace| workspace.docs.len()).sum();
    while total > MAX_TOTAL_INDEXED_DOCS {
        match indexes.shift_remove_index(0) {
            Some((_, evicted)) => total -= evicted.docs.len(),
            None => break,
        }
    }
    Ok(())
}

pub(super) fn index_failure(rejection: IndexRejection, headers: &HeaderMap) -> Response {
    match rejection {
        IndexRejection::UnsafePath => filesystem::failure(FsError::Unsafe, "", headers),
        IndexRejection::NotFound(path) => filesystem::failure(FsError::System(Errno::NOENT), &path, headers),
        IndexRejection::TooLarge | IndexRejection::WorkspaceFull => {
            native_json(StatusCode::PAYLOAD_TOO_LARGE, json!({"error": "Workspace index limit exceeded"}), headers)
        }
    }
}

pub(super) fn search(key: &str, spec: &SearchSpec, checkout: &Checkout) -> Result<Vec<Value>, (FsError, String)> {
    let query_tokens = tokenize(&spec.query);
    if query_tokens.is_empty() {
        return Ok(Vec::new());
    }
    let indexed: Vec<(String, DocEntry)> = indexes()
        .get(key)
        .map(|workspace| workspace.docs.iter().map(|(path, doc)| (path.clone(), doc.clone())).collect())
        .unwrap_or_default();
    let mut survivors: Vec<(String, DocEntry)> = Vec::with_capacity(indexed.len());
    for (path, doc) in indexed {
        let resolved = match checkout.resolve_path(&path) {
            Ok(resolved) => resolved,
            Err(_) => continue,
        };
        let stat = match checkout.stat(&resolved) {
            Ok(stat) => stat,
            Err(_) => continue,
        };
        if stat.kind != EntryKind::File {
            continue;
        }
        let bytes = match checkout.read(&resolved) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        if bytes != doc.content.as_bytes() {
            continue;
        }
        survivors.push((path, doc));
    }
    let total = survivors.len();
    if total == 0 {
        return Ok(Vec::new());
    }
    let average_length = survivors.iter().map(|(_, doc)| doc.length as f64).sum::<f64>() / total as f64;
    let term_document_frequencies: Vec<(String, usize)> = query_tokens.iter().map(|token| {
        let document_frequency = survivors.iter()
            .filter(|(_, doc)| doc.term_freqs.contains_key(token))
            .count();
        (token.clone(), document_frequency)
    }).collect();
    let mut scored: Vec<(String, DocEntry, f64)> = Vec::with_capacity(total);
    for (path, doc) in survivors {
        let mut score = 0.0;
        let mut matched = false;
        for (token, document_frequency) in &term_document_frequencies {
            let term_frequency = *doc.term_freqs.get(token).unwrap_or(&0);
            if term_frequency == 0 {
                continue;
            }
            matched = true;
            score += bm25_score(term_frequency, *document_frequency, total, average_length, doc.length);
        }
        if matched && score >= spec.min_score {
            scored.push((path, doc, score));
        }
    }
    scored.sort_by(|left, right| {
        right.2.partial_cmp(&left.2)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    let top_k = if spec.top_k == 0.0 { 5.0 } else { spec.top_k };
    let take = if top_k < 0.0 {
        scored.len().saturating_sub((-top_k) as usize)
    } else {
        scored.len().min(top_k as usize)
    };
    let mut results = Vec::with_capacity(take);
    for (path, doc, score) in scored.into_iter().take(take) {
        let mut result = json!({"id": path, "content": doc.content, "score": score});
        if let Some((start, end)) = line_range(&doc.content, &query_tokens) {
            result["lineRange"] = json!({"start": start, "end": end});
        }
        result["scoreDetails"] = json!({"bm25": score});
        results.push(result);
    }
    Ok(results)
}

