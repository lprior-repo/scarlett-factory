use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use indexmap::IndexMap;

use super::workspace_fs::{Checkout, FsError, WorkspacePath};

const MAX_DOCUMENT_BYTES: usize = 256 * 1024;
const MAX_INDEX_BYTES: usize = 1024 * 1024;
const MAX_DOCUMENTS: usize = 128;
const STOPWORDS: [&str; 26] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "he", "in", "is", "it",
    "its", "of", "on", "or", "that", "the", "to", "was", "were", "will", "with",
];

#[derive(Debug, Default)]
pub(super) struct Index(Mutex<IndexMap<String, Document>>);

#[derive(Debug)]
struct Document {
    id: String,
    content: String,
    terms: HashMap<String, usize>,
    length: usize,
    index_bytes: usize,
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
    fn new(id: String, content: String, path: &str) -> Result<Self, FsError> {
        let mut index_bytes = id.capacity() + content.capacity() + path.len() + 256;
        let mut terms = HashMap::new();
        let mut length = 0;
        for token in tokens(&content) {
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

fn current(checkout: &Checkout, path: &WorkspacePath, content: &str) -> Result<(), FsError> {
    match checkout.read_bounded(path, content.len()) {
        Ok(bytes) if bytes == content.as_bytes() => Ok(()),
        Ok(_) | Err(FsError::Limit) => Err(FsError::Changed),
        Err(error) => Err(error),
    }
}

impl Checkout {
    pub fn rank_documents(
        documents: impl IntoIterator<Item = (String, String)>,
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
        for (id, content) in documents {
            if content.len() > MAX_DOCUMENT_BYTES || index.len() == MAX_DOCUMENTS {
                return Err(FsError::Limit);
            }
            let doc = Document::new(id.clone(), content, &id)?;
            remaining = remaining
                .checked_sub(doc.index_bytes)
                .ok_or(FsError::Limit)?;
            index.insert(id, doc);
        }
        Ok(matches(&index, &query, limit as f64, min_score))
    }

    pub fn index_keyword_document(&self, id: String, content: String) -> Result<(), FsError> {
        if content.len() > MAX_DOCUMENT_BYTES {
            return Err(FsError::Limit);
        }
        let path = self.resolve_path(&id)?;
        let key = path.absolute();
        let doc = Document::new(id, content, &key)?;
        let mut index = self
            .keyword_index
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        current(self, &path, &doc.content)?;
        index.retain(|key, doc| {
            self.resolve_path(key)
                .and_then(|path| current(self, &path, &doc.content))
                .is_ok()
        });
        let total = index
            .iter()
            .filter(|(path, _)| *path != &key)
            .map(|(_, doc)| doc.index_bytes)
            .sum::<usize>();
        if total + doc.index_bytes > MAX_INDEX_BYTES
            || (index.len() == MAX_DOCUMENTS && !index.contains_key(&key))
        {
            return Err(FsError::Limit);
        }
        index.shift_remove(&key);
        index.insert(key, doc);
        Ok(())
    }

    pub fn search_keywords(&self, query: &str, top_k: f64, min_score: f64) -> Vec<Match> {
        let query: Vec<_> = tokens(query).collect();
        if query.is_empty() {
            return Vec::new();
        }
        let mut index = self
            .keyword_index
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        index.retain(|key, doc| {
            self.resolve_path(key)
                .and_then(|path| current(self, &path, &doc.content))
                .is_ok()
        });
        matches(&index, &query, top_k, min_score)
    }
}

fn matches(
    index: &IndexMap<String, Document>,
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
    index: &'a IndexMap<String, Document>,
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
            let (_, score) = scores.entry(position).or_insert((doc, 0.0));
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

fn line_range(content: &str, query: &HashSet<&str>) -> Option<(usize, usize)> {
    let mut matches = content.split('\n').enumerate().filter_map(|(index, line)| {
        tokens(line)
            .any(|token| query.contains(token.as_str()))
            .then_some(index + 1)
    });
    let first = matches.next()?;
    Some((first, matches.last().map_or(first, |last| last)))
}
