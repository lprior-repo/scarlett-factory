use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use rustix::io::Errno;

use super::workspace_fs::inspection::Query;
use super::workspace_fs::{Checkout, EntryKind, FileFingerprint, FsError, WorkspacePath};

const MAX_DOCUMENT_BYTES: usize = 3 * 1024 * 1024;
const MAX_INDEX_BYTES: usize = 4 * 1024 * 1024;
const MAX_IGNORE_BATCH_BYTES: usize = 512 * 1024;
const MAX_DOCUMENTS: usize = 256;
const MAX_WORKSPACE_FILES: usize = 256;
const MAX_WORKSPACE_SCAN_FILES: usize = 4096;
const MAX_WORKSPACE_BYTES: usize = 4 * 1024 * 1024;
const MAX_WORKSPACE_SEARCH_TIME: Duration = Duration::from_secs(15);
const STOPWORDS: [&str; 26] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "he", "in", "is", "it",
    "its", "of", "on", "or", "that", "the", "to", "was", "were", "will", "with",
];

#[derive(Debug)]
struct Document {
    id: String,
    content: String,
    terms: HashMap<String, usize>,
    length: usize,
    index_bytes: usize,
}

#[derive(Debug)]
pub(super) struct WorkspaceIndex {
    documents: IndexMap<String, Arc<Document>>,
    fingerprints: HashMap<String, FileFingerprint>,
    indexed_documents: IndexMap<String, Arc<Document>>,
}

impl WorkspaceIndex {
    pub(super) fn retain_indexed_documents(&mut self) {
        self.indexed_documents
            .retain(|path, _| workspace_path_allowed(path));
        self.documents = self.indexed_documents.clone();
        self.fingerprints.clear();
    }
}

pub struct Match {
    pub id: String,
    pub content: String,
    pub score: f64,
    pub line_range: Option<(usize, usize)>,
}

fn tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|character: char| {
        !(character.is_alphabetic() || character.is_numeric() || character == '_')
    })
    .filter(|token| token.encode_utf16().take(2).count() == 2)
    .map(str::to_lowercase)
    .filter(|token| !STOPWORDS.contains(&token.as_str()))
}

impl Document {
    fn new(id: String, content: String, additional: &str, path: &str) -> Result<Self, FsError> {
        let mut index_bytes =
            id.capacity() + content.capacity() + path.len() + additional.len() + 256;
        let mut terms = HashMap::new();
        let mut length = 0;
        for token in tokens(&content).chain(tokens(additional)) {
            if let Some(count) = terms.get_mut(&token) {
                *count += 1;
            } else {
                index_bytes += token.capacity() + 96;
                if index_bytes > MAX_INDEX_BYTES {
                    return Err(FsError::Limit);
                }
                terms.insert(token, 1);
            }
            length += 1;
        }
        Ok(Self {
            id,
            content,
            terms,
            length,
            index_bytes,
        })
    }
}

impl BaseScore {
    fn term(self, doc: &Document, query: &str, df: usize) -> f64 {
        let Some(&tf) = doc.terms.get(query) else {
            return 0.0;
        };
        let tf = tf as f64;
        let idf = (1.0 + (self.documents as f64 - df as f64 + 0.5) / (df as f64 + 0.5)).ln();
        let factor = 1.5 * (0.25 + 0.75 * doc.length as f64 / self.average_length);
        idf * (tf * 2.5 / (tf + factor))
    }
}

#[derive(Clone, Copy)]
struct BaseScore {
    documents: usize,
    average_length: f64,
}

impl Checkout {
    pub fn index_document(&self, path: String, content: String) -> Result<(), FsError> {
        let path = WorkspacePath::parse(&path)?.as_str().to_owned();
        if !workspace_path_allowed(&path) {
            return Err(FsError::System(Errno::PERM));
        }
        if content.len() > MAX_DOCUMENT_BYTES {
            return Err(FsError::Limit);
        }
        let document = Arc::new(Document::new(path.clone(), content, "", &path)?);
        let started = Instant::now();
        let inspection = self.inspection();
        let paths = workspace_paths(&inspection, started)?;
        let mut cached = self.keyword_index();
        let mut index = reconcile_workspace_index(self, paths, cached.as_ref(), started)?;
        fit_document(&index.documents, &path, &document)?;
        index.documents.insert(path.clone(), Arc::clone(&document));
        index.indexed_documents.insert(path, document);
        *cached = Some(index);
        Ok(())
    }

    pub fn rank_documents_with_fields(
        documents: impl IntoIterator<Item = (String, String, String)>,
        query: &str,
        limit: usize,
        min_score: f64,
    ) -> Result<Vec<Match>, FsError> {
        let query: Vec<_> = tokens(query).collect();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut index = IndexMap::new();
        let mut remaining = MAX_INDEX_BYTES;
        for (id, content, additional) in documents {
            if content.len().saturating_add(additional.len()) > MAX_DOCUMENT_BYTES
                || index.len() == MAX_DOCUMENTS
            {
                return Err(FsError::Limit);
            }
            if content
                .len()
                .saturating_add(additional.len())
                .saturating_add(id.len())
                > remaining
            {
                return Err(FsError::Limit);
            }
            let doc = Document::new(id.clone(), content, &additional, &id)?;
            if doc.index_bytes > remaining {
                return Err(FsError::Limit);
            }
            remaining -= doc.index_bytes;
            index.insert(id, Arc::new(doc));
        }
        Ok(matches(&index, &query, limit as f64, min_score))
    }

    pub fn search_path_allowed(path: &str) -> bool {
        workspace_path_allowed(path)
    }

    pub fn search_workspace_keywords(
        &self,
        query: &str,
        top_k: f64,
        min_score: f64,
    ) -> Result<Vec<Match>, FsError> {
        if top_k < 1.0 || tokens(query).next().is_none() {
            return Ok(Vec::new());
        }
        let started = Instant::now();
        let inspection = self.inspection();
        let paths = workspace_paths(&inspection, started)?;
        if started.elapsed() > MAX_WORKSPACE_SEARCH_TIME {
            return Err(FsError::Limit);
        }
        let mut cached = self.keyword_index();
        let index = reconcile_workspace_index(self, paths, cached.as_ref(), started)?;
        if started.elapsed() > MAX_WORKSPACE_SEARCH_TIME {
            return Err(FsError::Limit);
        }
        let hits = matches(
            &index.documents,
            &tokens(query).collect::<Vec<_>>(),
            top_k.min(MAX_WORKSPACE_FILES as f64),
            min_score,
        );
        *cached = Some(index);
        if started.elapsed() > MAX_WORKSPACE_SEARCH_TIME {
            return Err(FsError::Limit);
        }
        Ok(hits)
    }
}

fn workspace_paths(
    inspection: &super::workspace_fs::inspection::Inspection<'_>,
    started: Instant,
) -> Result<Vec<String>, FsError> {
    let output = inspection.run(Query::Files, MAX_INDEX_BYTES)?;
    if output.truncated {
        return Err(FsError::Limit);
    }
    if output.status != Some(0) {
        return Err(FsError::Unsafe);
    }
    let text = String::from_utf8(output.stdout).map_err(|_| FsError::Unsafe)?;
    let mut paths = Vec::new();
    let mut batch = Vec::new();
    let mut candidates = Vec::new();
    let mut bytes: usize = 0;
    let mut scanned = 0;
    for path in text
        .split_terminator('\0')
        .filter(|path| workspace_path_allowed(path))
    {
        scanned += 1;
        if scanned > MAX_WORKSPACE_SCAN_FILES {
            return Err(FsError::Limit);
        }
        bytes = bytes.checked_add(path.len() + 1).ok_or(FsError::Limit)?;
        if bytes > MAX_INDEX_BYTES {
            return Err(FsError::Limit);
        }
        if batch.len() + path.len() + 1 > MAX_IGNORE_BATCH_BYTES && !batch.is_empty() {
            filter_ignored_batch(inspection, &mut batch, &mut candidates, &mut paths, started)?;
        }
        batch.extend_from_slice(path.as_bytes());
        batch.push(0);
        candidates.push(path);
    }
    filter_ignored_batch(inspection, &mut batch, &mut candidates, &mut paths, started)?;
    Ok(paths)
}

fn filter_ignored_batch(
    inspection: &super::workspace_fs::inspection::Inspection<'_>,
    input: &mut Vec<u8>,
    candidates: &mut Vec<&str>,
    paths: &mut Vec<String>,
    started: Instant,
) -> Result<(), FsError> {
    if input.is_empty() {
        return Ok(());
    }
    if started.elapsed() > MAX_WORKSPACE_SEARCH_TIME {
        return Err(FsError::Limit);
    }
    let output = inspection.run(Query::SearchIgnored(input), MAX_IGNORE_BATCH_BYTES)?;
    input.clear();
    if output.truncated {
        return Err(FsError::Limit);
    }
    if !matches!(output.status, Some(0 | 1)) {
        return Err(FsError::Unsafe);
    }
    let ignored = std::str::from_utf8(&output.stdout)
        .map_err(|_| FsError::Unsafe)?
        .split_terminator('\0')
        .collect::<HashSet<_>>();
    for path in candidates.drain(..) {
        if !ignored.contains(path) {
            paths.push(path.to_owned());
        }
    }
    Ok(())
}

fn reconcile_workspace_index(
    checkout: &Checkout,
    paths: Vec<String>,
    previous: Option<&WorkspaceIndex>,
    started: Instant,
) -> Result<WorkspaceIndex, FsError> {
    if paths.len() > MAX_WORKSPACE_SCAN_FILES {
        return Err(FsError::Limit);
    }
    let mut documents = IndexMap::new();
    let mut fingerprints = HashMap::new();
    let mut remaining = MAX_WORKSPACE_BYTES;
    let mut index_remaining = MAX_INDEX_BYTES;
    let mut files = 0;
    for path in paths {
        if started.elapsed() > MAX_WORKSPACE_SEARCH_TIME {
            return Err(FsError::Limit);
        }
        let workspace_path = WorkspacePath::parse(&path)?;
        if let Some(index) = previous {
            if let Some(document) = index.indexed_documents.get(&path) {
                if document.index_bytes > index_remaining {
                    return Err(FsError::Limit);
                }
                index_remaining = index_remaining
                    .checked_sub(document.index_bytes)
                    .ok_or(FsError::Limit)?;
                documents.insert(path.clone(), Arc::clone(document));
                continue;
            }
        }
        let (stat, fingerprint) = match checkout.stat_with_fingerprint(&workspace_path) {
            Ok((stat, fingerprint)) if stat.kind == EntryKind::File => (stat, fingerprint),
            Ok(_)
            | Err(FsError::Unsafe)
            | Err(FsError::System(Errno::LOOP | Errno::XDEV | Errno::NOENT | Errno::NOTDIR)) => {
                continue;
            }
            Err(FsError::System(Errno::ACCESS | Errno::PERM)) => continue,
            Err(error) => return Err(error),
        };
        files += 1;
        if files > MAX_WORKSPACE_FILES {
            return Err(FsError::Limit);
        }
        let file_size = usize::try_from(stat.size).map_err(|_| FsError::Limit)?;
        if file_size > MAX_DOCUMENT_BYTES || file_size > remaining {
            return Err(FsError::Limit);
        }
        remaining = remaining.checked_sub(file_size).ok_or(FsError::Limit)?;
        let cached = previous
            .and_then(|index| {
                index
                    .documents
                    .get(&path)
                    .zip(index.fingerprints.get(&path))
            })
            .filter(|(_, old_fingerprint)| **old_fingerprint == fingerprint)
            .map(|(document, _)| Arc::clone(document));
        let document = if let Some(document) = cached {
            document
        } else {
            let bytes =
                checkout.read_bounded(&workspace_path, MAX_DOCUMENT_BYTES.min(file_size))?;
            if bytes.len() != file_size {
                return Err(FsError::Changed);
            }
            let (_, current_fingerprint) = checkout.stat_with_fingerprint(&workspace_path)?;
            if current_fingerprint != fingerprint {
                return Err(FsError::Changed);
            }
            if bytes.contains(&0) {
                continue;
            }
            let Ok(content) = String::from_utf8(bytes) else {
                continue;
            };
            Arc::new(Document::new(path.clone(), content, "", &path)?)
        };
        if document.index_bytes > index_remaining {
            return Err(FsError::Limit);
        }
        index_remaining = index_remaining
            .checked_sub(document.index_bytes)
            .ok_or(FsError::Limit)?;
        fingerprints.insert(path.clone(), fingerprint);
        documents.insert(path, document);
    }
    let (documents, indexed_documents) = retain_indexed_documents(documents, previous)?;
    Ok(WorkspaceIndex {
        documents,
        fingerprints,
        indexed_documents,
    })
}

fn retain_indexed_documents(
    mut documents: IndexMap<String, Arc<Document>>,
    previous: Option<&WorkspaceIndex>,
) -> Result<
    (
        IndexMap<String, Arc<Document>>,
        IndexMap<String, Arc<Document>>,
    ),
    FsError,
> {
    let mut indexed_documents = IndexMap::new();
    if let Some(previous) = previous {
        for (path, document) in &previous.indexed_documents {
            if !workspace_path_allowed(path) {
                continue;
            }
            if documents.contains_key(path) {
                indexed_documents.insert(path.clone(), Arc::clone(document));
                continue;
            }
            fit_document(&documents, path, document)?;
            documents.insert(path.clone(), Arc::clone(document));
            indexed_documents.insert(path.clone(), Arc::clone(document));
        }
    }
    Ok((documents, indexed_documents))
}

fn fit_document(
    documents: &IndexMap<String, Arc<Document>>,
    path: &str,
    document: &Document,
) -> Result<(), FsError> {
    let previous = documents.get(path).map_or(0, |current| current.index_bytes);
    let used = documents
        .values()
        .try_fold(0usize, |total, current| {
            total.checked_add(current.index_bytes)
        })
        .ok_or(FsError::Limit)?;
    let replacing = documents.contains_key(path);
    let projected = used
        .checked_sub(previous)
        .and_then(|used| used.checked_add(document.index_bytes))
        .ok_or(FsError::Limit)?;
    if projected > MAX_INDEX_BYTES || (documents.len() >= MAX_DOCUMENTS && !replacing) {
        return Err(FsError::Limit);
    }
    Ok(())
}

fn workspace_path_allowed(path: &str) -> bool {
    !path.is_empty() && path.split('/').all(sensitive_part_allowed)
}

fn sensitive_part_allowed(part: &str) -> bool {
    if part.starts_with(".scarlett-write-") || part.starts_with(".skill-stage-") {
        return false;
    }
    let lower = part.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        ".git"
            | ".scarlett-sandbox"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".kube"
            | ".docker"
            | ".azure"
            | ".gcloud"
            | ".terraform"
    ) {
        return false;
    }
    if lower == ".env"
        || (lower.starts_with(".env.")
            && !matches!(
                lower.as_str(),
                ".env.example" | ".env.sample" | ".env.template"
            ))
        || lower.starts_with(".envrc")
    {
        return false;
    }
    if lower.starts_with("client_secret") && lower.ends_with(".json") {
        return false;
    }
    if ["json", "yaml", "yml", "toml"].iter().any(|extension| {
        lower.ends_with(&format!(".secret.{extension}"))
            || lower.ends_with(&format!(".secrets.{extension}"))
    }) {
        return false;
    }
    let stem = lower
        .split_once('.')
        .map_or(lower.as_str(), |(stem, _)| stem);
    if stem.ends_with("-credential") || stem.ends_with("-credentials") {
        return false;
    }
    if matches!(
        stem,
        "credential"
            | "credentials"
            | "secret"
            | "secrets"
            | "authorized_keys"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | "id_ed25519_sk"
            | "identity"
    ) || matches!(
        lower.as_str(),
        ".netrc" | ".npmrc" | ".pypirc" | ".vault-token" | ".git-credentials" | ".gitconfig"
    ) || matches!(
        lower
            .strip_suffix(".yaml")
            .or_else(|| lower.strip_suffix(".yml"))
            .or_else(|| lower.strip_suffix(".json"))
            .unwrap_or(&lower),
        "kubeconfig" | ".kubeconfig"
    ) {
        return false;
    }
    !matches!(
        lower.rsplit('.').next(),
        Some("pem" | "key" | "p12" | "pfx" | "crt" | "cer" | "ppk" | "jks" | "keystore")
    )
}

fn matches(
    index: &IndexMap<String, Arc<Document>>,
    query: &[String],
    top_k: f64,
    min_score: f64,
) -> Vec<Match> {
    let mut ranked = rank(index, query, min_score);
    let count = if top_k < 0.0 {
        ranked.len().saturating_sub(-top_k as usize)
    } else {
        top_k as usize
    };
    ranked.truncate(count);
    let terms: HashSet<_> = query.iter().map(String::as_str).collect();
    ranked
        .into_iter()
        .map(|(doc, score)| Match {
            id: doc.id.clone(),
            content: doc.content.clone(),
            score,
            line_range: line_range(&doc.content, &terms),
        })
        .collect()
}

fn rank<'a>(
    index: &'a IndexMap<String, Arc<Document>>,
    query: &[String],
    min_score: f64,
) -> Vec<(&'a Document, f64)> {
    let total_length: usize = index.values().map(|doc| doc.length).sum();
    if total_length == 0 {
        return Vec::new();
    }
    let base = BaseScore {
        documents: index.len(),
        average_length: total_length as f64 / index.len() as f64,
    };
    let mut scores = IndexMap::new();
    for term in query {
        let matching = index
            .values()
            .enumerate()
            .filter(|(_, doc)| doc.terms.contains_key(term));
        let frequency = matching.clone().count();
        for (position, doc) in matching {
            let (_, score) = scores.entry(position).or_insert((doc.as_ref(), 0.0));
            *score += base.term(doc, term, frequency);
        }
    }
    let mut ranked: Vec<_> = scores
        .into_values()
        .filter(|(_, score)| *score >= min_score)
        .collect();
    ranked.sort_by(|(_, left), (_, right)| right.total_cmp(left));
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(path: &str) -> Arc<Document> {
        Arc::new(Document::new(path.to_owned(), "sharedneedle".to_owned(), "", path).unwrap())
    }

    #[test]
    fn sensitive_name_filter_blocks_credential_files_only() {
        for (path, allowed) in [
            (".env", false),
            ("config/.env.local", false),
            ("config/.ENV.production", false),
            (".env.example", true),
            (".env.sample", true),
            (".env.template", true),
            (".envrc", false),
            (".envrc.local", false),
            ("config/.envrc.prod", false),
            ("kubeconfig", false),
            (".kube/config", false),
            ("config/kubeconfig.yaml", false),
            ("KUBECONFIG", false),
            (".kubeconfig", false),
            (".git-credentials", false),
            (".gitconfig", false),
            ("config/.git-credentials", false),
            (".environment", true),
            ("environment", true),
            ("aws_credentials.json", true),
            (".aws/credentials", false),
            ("credentials", false),
            ("credentials.json", false),
            ("database.secret.json", false),
            ("database.secrets.yaml", false),
            ("database.secret.yml", false),
            ("database.secrets.toml", false),
            ("client_secret.json", false),
            ("client_secret_production.json", false),
            ("CLIENT_SECRET_PRODUCTION.JSON", false),
            ("client_secret.txt", true),
            ("id_rsa", false),
            ("keys/id_ed25519.pub", false),
            ("id_ed25519", false),
            ("id_ecdsa", false),
            ("id_dsa", false),
            ("credential", false),
            ("database.secret.txt", true),
            ("database.secrets.md", true),
            ("server.pem", false),
            ("server.key", false),
            ("store.p12", false),
            ("store.pfx", false),
            ("store.jks", false),
            ("store.keystore", false),
            ("SERVER.PEM", false),
            ("config/server.KEY", false),
            ("certs/server.CRT", false),
            (".netrc", false),
            (".npmrc", false),
            (".pypirc", false),
            (".vault-token", false),
            ("authorized_keys", false),
            (".ssh/config", false),
            (".gnupg/pubring.kbx", false),
            (".git/config", false),
            (".skill-stage-x/notes.txt", false),
            (".scarlett-write-x/notes.txt", false),
            ("secretary.rs", true),
            ("secret_store.rs", true),
            ("src/credentials_helper.rs", true),
            ("docs/secrets-management.md", true),
            ("src/secretary/notes.txt", true),
            ("my-credentials.json", false),
            ("notes.txt", true),
            ("src/keynote.rs", true),
            ("my.identity.rs", true),
        ] {
            assert_eq!(workspace_path_allowed(path), allowed, "{path}");
        }
    }

    #[test]
    fn reconciliation_drops_filtered_virtual_documents() -> Result<(), FsError> {
        let mut indexed_documents = IndexMap::new();
        indexed_documents.insert("virtual.txt".to_owned(), document("virtual.txt"));
        indexed_documents.insert(
            "private/.env.local".to_owned(),
            document("private/.env.local"),
        );
        let previous = WorkspaceIndex {
            documents: indexed_documents.clone(),
            fingerprints: HashMap::new(),
            indexed_documents,
        };
        let (documents, retained) = retain_indexed_documents(IndexMap::new(), Some(&previous))?;
        assert!(documents.contains_key("virtual.txt"));
        assert!(retained.contains_key("virtual.txt"));
        assert!(!documents.contains_key("private/.env.local"));
        assert!(!retained.contains_key("private/.env.local"));
        let mut current = WorkspaceIndex {
            documents: retained.clone(),
            fingerprints: HashMap::new(),
            indexed_documents: retained,
        };
        current.indexed_documents.insert(
            "private/.env.local".to_owned(),
            document("private/.env.local"),
        );
        current.documents = current.indexed_documents.clone();
        current.retain_indexed_documents();
        assert!(current.documents.contains_key("virtual.txt"));
        assert!(!current.documents.contains_key("private/.env.local"));
        assert!(!current.indexed_documents.contains_key("private/.env.local"));
        Ok(())
    }
}

fn line_range(content: &str, query: &HashSet<&str>) -> Option<(usize, usize)> {
    let mut matches = content.split('\n').enumerate().filter_map(|(index, line)| {
        tokens(line)
            .any(|token| query.contains(token.as_str()))
            .then_some(index + 1)
    });
    let first = matches.next()?;
    Some((first, matches.last().map_or(first, |last| last)))
}
