use std::collections::HashMap;

use serde_json::{Map, Value};
use unicode_categories::UnicodeCategories;
use unicode_normalization_alignments::UnicodeNormalization;

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_VOCAB_ENTRIES: usize = 1 << 20;
pub const MAX_ADDED_TOKENS: usize = 1024;
pub const MAX_TOKEN_BYTES: usize = 128;
pub const MAX_SEQUENCE_LENGTH: usize = 1 << 16;
pub const MAX_TEMPLATE_ITEMS: usize = 64;

const ROOT: &str = "tokenizer.json";
const NORMALIZER: &str = "normalizer";
const PRE_TOKENIZER: &str = "pre_tokenizer";
const POST_PROCESSOR: &str = "post_processor";
const MODEL: &str = "model";
const VOCAB: &str = "model vocab";
const ADDED_TOKEN: &str = "added_tokens entry";
const SPECIAL_TOKEN: &str = "post_processor special_tokens entry";
const TEMPLATE_PIECE: &str = "post_processor template piece";

type Parsed<T> = Result<T, WordPieceError>;
type Vocab = HashMap<Box<str>, u32>;

#[derive(Debug, thiserror::Error)]
pub enum WordPieceError {
    #[error("tokenizer.json is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("tokenizer.json {component} has unsupported type {found:?}")]
    UnsupportedComponent {
        component: &'static str,
        found: String,
    },
    #[error("tokenizer.json {component} has unknown option {option:?}")]
    UnknownOption {
        component: &'static str,
        option: String,
    },
    #[error("tokenizer.json {component} is missing option {option:?}")]
    MissingOption {
        component: &'static str,
        option: &'static str,
    },
    #[error("tokenizer.json {component} option {option:?} is not supported: {reason}")]
    InvalidOption {
        component: &'static str,
        option: &'static str,
        reason: &'static str,
    },
    #[error("tokenizer {what} exceeds the limit of {max}")]
    TooLarge { what: &'static str, max: usize },
    #[error("added token id space is exhausted")]
    TokenIdOverflow,
    #[error("input of {len} bytes exceeds the limit of {MAX_INPUT_BYTES} bytes")]
    InputTooLong { len: usize },
    #[error("model_max_length is shorter than the tokenizer's special-token prefix and suffix")]
    LengthBelowSpecialTokens,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoding {
    pub ids: Vec<u32>,
    pub attention_mask: Vec<u32>,
    pub type_ids: Vec<u32>,
}

impl Encoding {
    fn push(&mut self, id: u32, mask: u32, type_id: u32) {
        self.ids.push(id);
        self.attention_mask.push(mask);
        self.type_ids.push(type_id);
    }
}

#[derive(Debug, Clone, Copy)]
struct BertNormalizer {
    clean_text: bool,
    handle_chinese_chars: bool,
    strip_accents: bool,
    lowercase: bool,
}

#[derive(Debug)]
struct Model {
    vocab: Vocab,
    unk_id: u32,
    prefix: Box<str>,
    max_chars: usize,
}

#[derive(Debug)]
enum Piece {
    Sequence { type_id: u32 },
    Special { ids: Vec<u32>, type_id: u32 },
}

#[derive(Debug)]
struct Template {
    pieces: Vec<Piece>,
    added: usize,
}

#[derive(Debug, Default)]
struct TrieNode {
    edges: Vec<(u8, usize)>,
    id: Option<u32>,
}

#[derive(Debug)]
struct Trie {
    nodes: Vec<TrieNode>,
}

#[derive(Debug)]
struct AddedVocabulary {
    ids: HashMap<String, u32>,
    trie: Trie,
}

#[derive(Debug)]
pub struct WordPiece {
    normalizer: Option<BertNormalizer>,
    bert_pre_tokenizer: bool,
    model: Model,
    template: Template,
    added: AddedVocabulary,
    max_length: usize,
    pad_id: u32,
}

fn to_u32(n: u64) -> Option<u32> {
    match u32::try_from(n) {
        Ok(value) => Some(value),
        Err(_) => None,
    }
}

fn to_usize(n: u64) -> Option<usize> {
    match usize::try_from(n) {
        Ok(value) => Some(value),
        Err(_) => None,
    }
}

fn object<'a>(value: &'a Value, component: &'static str) -> Parsed<&'a Map<String, Value>> {
    value.as_object().ok_or(WordPieceError::InvalidOption {
        component,
        option: "value",
        reason: "must be an object",
    })
}

fn check_keys(map: &Map<String, Value>, component: &'static str, allowed: &[&str]) -> Parsed<()> {
    match map.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(option) => Err(WordPieceError::UnknownOption {
            component,
            option: String::from(option.as_str()),
        }),
        None => Ok(()),
    }
}

fn required<'a>(
    map: &'a Map<String, Value>,
    component: &'static str,
    option: &'static str,
) -> Parsed<&'a Value> {
    map.get(option)
        .ok_or(WordPieceError::MissingOption { component, option })
}

fn optional<'a>(map: &'a Map<String, Value>, option: &str) -> Option<&'a Value> {
    map.get(option).filter(|value| !value.is_null())
}

fn expect_type(map: &Map<String, Value>, component: &'static str, expected: &str) -> Parsed<()> {
    let found = required(map, component, "type")?;
    match found.as_str() {
        Some(kind) if kind == expected => Ok(()),
        _ => Err(WordPieceError::UnsupportedComponent {
            component,
            found: found.to_string(),
        }),
    }
}

fn boolean(
    map: &Map<String, Value>,
    component: &'static str,
    option: &'static str,
) -> Parsed<bool> {
    required(map, component, option)?
        .as_bool()
        .ok_or(WordPieceError::InvalidOption {
            component,
            option,
            reason: "must be a boolean",
        })
}

fn string<'a>(
    map: &'a Map<String, Value>,
    component: &'static str,
    option: &'static str,
) -> Parsed<&'a str> {
    required(map, component, option)?
        .as_str()
        .ok_or(WordPieceError::InvalidOption {
            component,
            option,
            reason: "must be a string",
        })
}

fn unsigned_32(
    map: &Map<String, Value>,
    component: &'static str,
    option: &'static str,
) -> Parsed<u32> {
    required(map, component, option)?
        .as_u64()
        .and_then(to_u32)
        .ok_or(WordPieceError::InvalidOption {
            component,
            option,
            reason: "must be an unsigned 32-bit integer",
        })
}

fn parse_normalizer(value: &Value) -> Parsed<BertNormalizer> {
    let map = object(value, NORMALIZER)?;
    expect_type(map, NORMALIZER, "BertNormalizer")?;
    check_keys(
        map,
        NORMALIZER,
        &[
            "type",
            "clean_text",
            "handle_chinese_chars",
            "strip_accents",
            "lowercase",
        ],
    )?;
    let lowercase = boolean(map, NORMALIZER, "lowercase")?;
    let strip_accents = match optional(map, "strip_accents") {
        None => lowercase,
        Some(value) => value.as_bool().ok_or(WordPieceError::InvalidOption {
            component: NORMALIZER,
            option: "strip_accents",
            reason: "must be a boolean or null",
        })?,
    };
    Ok(BertNormalizer {
        clean_text: boolean(map, NORMALIZER, "clean_text")?,
        handle_chinese_chars: boolean(map, NORMALIZER, "handle_chinese_chars")?,
        strip_accents,
        lowercase,
    })
}

fn parse_pre_tokenizer(value: &Value) -> Parsed<()> {
    let map = object(value, PRE_TOKENIZER)?;
    expect_type(map, PRE_TOKENIZER, "BertPreTokenizer")?;
    check_keys(map, PRE_TOKENIZER, &["type"])
}

fn parse_model(value: &Value) -> Parsed<Model> {
    let map = object(value, MODEL)?;
    expect_type(map, MODEL, "WordPiece")?;
    check_keys(
        map,
        MODEL,
        &[
            "type",
            "unk_token",
            "continuing_subword_prefix",
            "max_input_chars_per_word",
            "vocab",
        ],
    )?;
    let max_chars = required(map, MODEL, "max_input_chars_per_word")?
        .as_u64()
        .and_then(to_usize)
        .ok_or(WordPieceError::InvalidOption {
            component: MODEL,
            option: "max_input_chars_per_word",
            reason: "must be an unsigned integer",
        })?;
    let vocab = parse_vocab(required(map, MODEL, "vocab")?)?;
    let unk_id =
        *vocab
            .get(string(map, MODEL, "unk_token")?)
            .ok_or(WordPieceError::InvalidOption {
                component: MODEL,
                option: "unk_token",
                reason: "must be a vocabulary entry",
            })?;
    Ok(Model {
        vocab,
        unk_id,
        prefix: string(map, MODEL, "continuing_subword_prefix")?.into(),
        max_chars,
    })
}

fn parse_vocab(value: &Value) -> Parsed<Vocab> {
    let entries = object(value, VOCAB)?;
    if entries.len() > MAX_VOCAB_ENTRIES {
        return Err(WordPieceError::TooLarge {
            what: "vocabulary",
            max: MAX_VOCAB_ENTRIES,
        });
    }
    let mut vocab = HashMap::with_capacity(entries.len());
    for (token, id) in entries {
        let id = id
            .as_u64()
            .and_then(to_u32)
            .ok_or(WordPieceError::InvalidOption {
                component: VOCAB,
                option: "id",
                reason: "must be an unsigned 32-bit integer",
            })?;
        vocab.insert(token.as_str().into(), id);
    }
    Ok(vocab)
}

fn parse_special_tokens(value: &Value) -> Parsed<HashMap<String, Vec<u32>>> {
    let entries = object(value, "post_processor special_tokens")?;
    if entries.len() > MAX_TEMPLATE_ITEMS {
        return Err(WordPieceError::TooLarge {
            what: "template special tokens",
            max: MAX_TEMPLATE_ITEMS,
        });
    }
    let mut specials = HashMap::with_capacity(entries.len());
    for (key, entry) in entries {
        let map = object(entry, SPECIAL_TOKEN)?;
        check_keys(map, SPECIAL_TOKEN, &["id", "ids", "tokens"])?;
        if string(map, SPECIAL_TOKEN, "id")? != key {
            return Err(WordPieceError::InvalidOption {
                component: SPECIAL_TOKEN,
                option: "id",
                reason: "must equal its key",
            });
        }
        let ids = special_ids(map)?;
        let tokens = required(map, SPECIAL_TOKEN, "tokens")?.as_array();
        if tokens.map(Vec::len) != Some(ids.len()) {
            return Err(WordPieceError::InvalidOption {
                component: SPECIAL_TOKEN,
                option: "tokens",
                reason: "must be an array as long as ids",
            });
        }
        specials.insert(String::from(key.as_str()), ids);
    }
    Ok(specials)
}

fn special_ids(map: &Map<String, Value>) -> Parsed<Vec<u32>> {
    let invalid = WordPieceError::InvalidOption {
        component: SPECIAL_TOKEN,
        option: "ids",
        reason: "must be an array of unsigned 32-bit integers",
    };
    let items = required(map, SPECIAL_TOKEN, "ids")?
        .as_array()
        .ok_or(invalid)?;
    if items.len() > MAX_TEMPLATE_ITEMS {
        return Err(WordPieceError::TooLarge {
            what: "template special token ids",
            max: MAX_TEMPLATE_ITEMS,
        });
    }
    items
        .iter()
        .map(|item| {
            item.as_u64()
                .and_then(to_u32)
                .ok_or(WordPieceError::InvalidOption {
                    component: SPECIAL_TOKEN,
                    option: "ids",
                    reason: "must be an array of unsigned 32-bit integers",
                })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sequence {
    A,
    B,
}

fn parse_piece(
    value: &Value,
    specials: &HashMap<String, Vec<u32>>,
) -> Parsed<(Option<Sequence>, Piece)> {
    let wrapper = object(value, TEMPLATE_PIECE)?;
    let mut entries = wrapper.iter();
    let (Some((kind, inner)), None) = (entries.next(), entries.next()) else {
        return Err(WordPieceError::InvalidOption {
            component: TEMPLATE_PIECE,
            option: "value",
            reason: "must have exactly one of Sequence or SpecialToken",
        });
    };
    let inner = object(inner, TEMPLATE_PIECE)?;
    check_keys(inner, TEMPLATE_PIECE, &["id", "type_id"])?;
    let type_id = unsigned_32(inner, TEMPLATE_PIECE, "type_id")?;
    let id = string(inner, TEMPLATE_PIECE, "id")?;
    match kind.as_str() {
        "Sequence" => {
            let sequence = match id {
                "A" => Sequence::A,
                "B" => Sequence::B,
                _ => {
                    return Err(WordPieceError::InvalidOption {
                        component: TEMPLATE_PIECE,
                        option: "id",
                        reason: "a Sequence id must be A or B",
                    });
                }
            };
            Ok((Some(sequence), Piece::Sequence { type_id }))
        }
        "SpecialToken" => {
            let ids = specials.get(id).ok_or(WordPieceError::InvalidOption {
                component: TEMPLATE_PIECE,
                option: "id",
                reason: "must name an entry of special_tokens",
            })?;
            let ids = ids.iter().copied().collect();
            Ok((None, Piece::Special { ids, type_id }))
        }
        _ => Err(WordPieceError::UnknownOption {
            component: TEMPLATE_PIECE,
            option: String::from(kind.as_str()),
        }),
    }
}

fn parse_pieces(
    value: &Value,
    option: &'static str,
    specials: &HashMap<String, Vec<u32>>,
) -> Parsed<(Vec<Piece>, Vec<Sequence>)> {
    let items = value.as_array().ok_or(WordPieceError::InvalidOption {
        component: POST_PROCESSOR,
        option,
        reason: "must be an array",
    })?;
    if items.len() > MAX_TEMPLATE_ITEMS {
        return Err(WordPieceError::TooLarge {
            what: "template pieces",
            max: MAX_TEMPLATE_ITEMS,
        });
    }
    let mut pieces = Vec::with_capacity(items.len());
    let mut sequences = Vec::new();
    for item in items {
        let (sequence, piece) = parse_piece(item, specials)?;
        sequences.extend(sequence);
        pieces.push(piece);
    }
    Ok((pieces, sequences))
}

fn parse_post_processor(value: Option<&Value>) -> Parsed<Template> {
    let Some(value) = value else {
        return Ok(Template {
            pieces: vec![Piece::Sequence { type_id: 0 }],
            added: 0,
        });
    };
    let map = object(value, POST_PROCESSOR)?;
    expect_type(map, POST_PROCESSOR, "TemplateProcessing")?;
    check_keys(
        map,
        POST_PROCESSOR,
        &["type", "single", "pair", "special_tokens"],
    )?;
    let specials = parse_special_tokens(required(map, POST_PROCESSOR, "special_tokens")?)?;
    let (pieces, single) = parse_pieces(
        required(map, POST_PROCESSOR, "single")?,
        "single",
        &specials,
    )?;
    let (_, pair) = parse_pieces(required(map, POST_PROCESSOR, "pair")?, "pair", &specials)?;
    if single.as_slice() != [Sequence::A] {
        return Err(WordPieceError::InvalidOption {
            component: POST_PROCESSOR,
            option: "single",
            reason: "must use sequence A exactly once and no other sequence",
        });
    }
    if !pair.contains(&Sequence::A) || !pair.contains(&Sequence::B) {
        return Err(WordPieceError::InvalidOption {
            component: POST_PROCESSOR,
            option: "pair",
            reason: "must use both sequences",
        });
    }
    let added = pieces
        .iter()
        .map(|piece| match piece {
            Piece::Special { ids, .. } => ids.len(),
            Piece::Sequence { .. } => 0,
        })
        .sum();
    Ok(Template { pieces, added })
}

fn parse_added_token(value: &Value) -> Parsed<&str> {
    let map = object(value, ADDED_TOKEN)?;
    check_keys(
        map,
        ADDED_TOKEN,
        &[
            "id",
            "content",
            "single_word",
            "lstrip",
            "rstrip",
            "normalized",
            "special",
        ],
    )?;
    unsigned_32(map, ADDED_TOKEN, "id")?;
    boolean(map, ADDED_TOKEN, "special")?;
    for option in ["single_word", "lstrip", "rstrip", "normalized"] {
        if boolean(map, ADDED_TOKEN, option)? {
            return Err(WordPieceError::InvalidOption {
                component: ADDED_TOKEN,
                option,
                reason: "only false is supported",
            });
        }
    }
    string(map, ADDED_TOKEN, "content")
}

impl Trie {
    fn build(tokens: &HashMap<String, u32>) -> Self {
        let mut nodes = vec![TrieNode::default()];
        for (token, id) in tokens {
            let mut at = 0;
            for byte in token.bytes() {
                let existing = nodes
                    .get(at)
                    .and_then(|node| node.edges.iter().find(|edge| edge.0 == byte))
                    .map(|edge| edge.1);
                at = match existing {
                    Some(next) => next,
                    None => {
                        let next = nodes.len();
                        nodes.push(TrieNode::default());
                        if let Some(node) = nodes.get_mut(at) {
                            node.edges.push((byte, next));
                        }
                        next
                    }
                };
            }
            if let Some(node) = nodes.get_mut(at) {
                node.id = Some(*id);
            }
        }
        Self { nodes }
    }

    fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    fn longest(&self, bytes: &[u8]) -> Option<(usize, u32)> {
        let mut at = 0;
        let mut best = None;
        for (offset, byte) in bytes.iter().enumerate() {
            let next = self
                .nodes
                .get(at)?
                .edges
                .iter()
                .find(|edge| edge.0 == *byte)
                .map(|edge| edge.1);
            let Some(next) = next else { break };
            at = next;
            if let Some(id) = self.nodes.get(at).and_then(|node| node.id) {
                best = Some((offset + 1, id));
            }
        }
        best
    }
}

impl AddedVocabulary {
    fn empty() -> Self {
        Self {
            ids: HashMap::new(),
            trie: Trie::build(&HashMap::new()),
        }
    }

    fn next_id(&self, vocab_len: usize) -> Parsed<u32> {
        let size = u32::try_from(vocab_len).map_err(|_| WordPieceError::TooLarge {
            what: "vocabulary",
            max: MAX_VOCAB_ENTRIES,
        })?;
        match self.ids.values().copied().max() {
            None => Ok(size),
            Some(max) if max >= size || size == 0 => {
                max.checked_add(1).ok_or(WordPieceError::TokenIdOverflow)
            }
            Some(_) => Ok(size),
        }
    }

    fn add(&mut self, content: &str, vocab: &Vocab) -> Parsed<()> {
        if content.is_empty() {
            return Ok(());
        }
        let known = self.ids.contains_key(content);
        if content.len() > MAX_TOKEN_BYTES || (!known && self.ids.len() >= MAX_ADDED_TOKENS) {
            return Err(WordPieceError::TooLarge {
                what: "added token",
                max: MAX_TOKEN_BYTES,
            });
        }
        let id = match self.ids.get(content).or_else(|| vocab.get(content)) {
            Some(id) => *id,
            None => self.next_id(vocab.len())?,
        };
        self.ids.insert(String::from(content), id);
        Ok(())
    }

    fn rebuild(&mut self) {
        self.trie = Trie::build(&self.ids);
    }

    fn next_match(&self, text: &str, from: usize) -> Option<(usize, usize, u32)> {
        if self.trie.is_empty() {
            return None;
        }
        let tail = text.get(from..)?;
        tail.char_indices().find_map(|(offset, _)| {
            let start = from + offset;
            let (len, id) = self.trie.longest(text.as_bytes().get(start..)?)?;
            Some((start, start + len, id))
        })
    }
}

fn is_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r') || c.is_whitespace()
}

fn is_control(c: char) -> bool {
    !matches!(c, '\t' | '\n' | '\r') && c.is_other()
}

fn is_chinese_char(c: char) -> bool {
    matches!(
        u32::from(c),
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x2_0000..=0x2_A6DF
            | 0x2_A700..=0x2_B73F
            | 0x2_B740..=0x2_B81F
            | 0x2_B920..=0x2_CEAF
            | 0xF900..=0xFAFF
            | 0x2_F800..=0x2_FA1F
    )
}

fn is_bert_punctuation(c: char) -> bool {
    c.is_ascii_punctuation() || c.is_punctuation()
}

impl BertNormalizer {
    fn apply(&self, text: &str) -> String {
        let mut text = String::from(text);
        if self.clean_text {
            text = text
                .chars()
                .filter(|&c| !(c == '\0' || c == '\u{fffd}' || is_control(c)))
                .map(|c| if is_whitespace(c) { ' ' } else { c })
                .collect();
        }
        if self.handle_chinese_chars {
            text = text
                .chars()
                .flat_map(|c| {
                    let (before, after) = if is_chinese_char(c) {
                        (Some(' '), Some(' '))
                    } else {
                        (None, None)
                    };
                    before.into_iter().chain([c]).chain(after)
                })
                .collect();
        }
        if self.strip_accents {
            text = text
                .nfd()
                .map(|(c, _)| c)
                .filter(|c| !c.is_mark_nonspacing())
                .collect();
        }
        if self.lowercase {
            text = text.chars().flat_map(char::to_lowercase).collect();
        }
        text
    }
}

struct Words<'a> {
    rest: &'a str,
    whole: bool,
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.whole {
            let word = std::mem::take(&mut self.rest);
            return (!word.is_empty()).then_some(word);
        }
        let trimmed = self.rest.trim_start_matches(char::is_whitespace);
        let first = trimmed.chars().next()?;
        let len = if is_bert_punctuation(first) {
            first.len_utf8()
        } else {
            match trimmed.find(|c: char| c.is_whitespace() || is_bert_punctuation(c)) {
                Some(len) => len,
                None => trimmed.len(),
            }
        };
        let (word, rest) = trimmed.split_at(len);
        self.rest = rest;
        Some(word)
    }
}

impl Model {
    fn tokenize_word(&self, word: &str, out: &mut Vec<u32>, probe: &mut String) {
        if word.chars().nth(self.max_chars).is_some() {
            out.push(self.unk_id);
            return;
        }
        let mark = out.len();
        let mut start = 0;
        for _ in 0..word.len() {
            if start >= word.len() {
                return;
            }
            let Some((id, end)) = self.longest_piece(word, start, probe) else {
                out.truncate(mark);
                out.push(self.unk_id);
                return;
            };
            out.push(id);
            start = end;
        }
    }

    fn longest_piece(&self, word: &str, start: usize, probe: &mut String) -> Option<(u32, usize)> {
        let tail = word.get(start..)?;
        for (offset, c) in tail.char_indices().rev() {
            let end = start + offset + c.len_utf8();
            probe.clear();
            if start > 0 {
                probe.push_str(&self.prefix);
            }
            probe.push_str(word.get(start..end)?);
            if let Some(id) = self.vocab.get(probe.as_str()) {
                return Some((*id, end));
            }
        }
        None
    }
}

impl WordPiece {
    pub fn from_bytes(
        bytes: &[u8],
        max_length: usize,
        pad_id: u32,
    ) -> Result<Self, WordPieceError> {
        if max_length > MAX_SEQUENCE_LENGTH {
            return Err(WordPieceError::TooLarge {
                what: "sequence length",
                max: MAX_SEQUENCE_LENGTH,
            });
        }
        let document: Value = serde_json::from_slice(bytes)?;
        let root = object(&document, ROOT)?;
        check_keys(
            root,
            ROOT,
            &[
                "version",
                "truncation",
                "padding",
                "added_tokens",
                "normalizer",
                "pre_tokenizer",
                "post_processor",
                "decoder",
                MODEL,
            ],
        )?;
        let model = parse_model(required(root, ROOT, MODEL)?)?;
        let normalizer = optional(root, NORMALIZER)
            .map(parse_normalizer)
            .transpose()?;
        let bert_pre_tokenizer = optional(root, PRE_TOKENIZER)
            .map(parse_pre_tokenizer)
            .transpose()?
            .is_some();
        let template = parse_post_processor(optional(root, POST_PROCESSOR))?;
        if template.added > max_length {
            return Err(WordPieceError::LengthBelowSpecialTokens);
        }
        let added = Self::parse_added(root, &model.vocab)?;
        Ok(Self {
            normalizer,
            bert_pre_tokenizer,
            model,
            template,
            added,
            max_length,
            pad_id,
        })
    }

    fn parse_added(root: &Map<String, Value>, vocab: &Vocab) -> Parsed<AddedVocabulary> {
        let mut added = AddedVocabulary::empty();
        let Some(tokens) = optional(root, "added_tokens") else {
            return Ok(added);
        };
        let tokens = tokens.as_array().ok_or(WordPieceError::InvalidOption {
            component: ROOT,
            option: "added_tokens",
            reason: "must be an array",
        })?;
        if tokens.len() > MAX_ADDED_TOKENS {
            return Err(WordPieceError::TooLarge {
                what: "added tokens",
                max: MAX_ADDED_TOKENS,
            });
        }
        for token in tokens {
            added.add(parse_added_token(token)?, vocab)?;
        }
        added.rebuild();
        Ok(added)
    }

    pub fn add_special_token(&mut self, content: &str) -> Result<(), WordPieceError> {
        self.added.add(content, &self.model.vocab)?;
        self.added.rebuild();
        Ok(())
    }

    pub fn special_token_count(&self) -> usize {
        self.template.added
    }

    pub fn encode(&self, text: &str) -> Result<Encoding, WordPieceError> {
        if text.len() > MAX_INPUT_BYTES {
            return Err(WordPieceError::InputTooLong { len: text.len() });
        }
        let room = self.max_length.saturating_sub(self.template.added);
        Ok(self.assemble(&self.body(text, room)))
    }

    fn body(&self, text: &str, room: usize) -> Vec<u32> {
        let mut out = Vec::with_capacity(room);
        let mut probe = String::new();
        let mut at = 0;
        for _ in 0..text.len() {
            if at >= text.len() || out.len() >= room {
                break;
            }
            let next = self.added.next_match(text, at);
            let stop = next.map_or(text.len(), |found| found.0);
            let Some(piece) = text.get(at..stop) else {
                break;
            };
            self.segment(piece, room, &mut out, &mut probe);
            match next {
                Some((_, end, id)) => {
                    out.push(id);
                    at = end;
                }
                None => break,
            }
        }
        out.truncate(room);
        out
    }

    fn segment(&self, text: &str, room: usize, out: &mut Vec<u32>, probe: &mut String) {
        let normalized = match &self.normalizer {
            Some(normalizer) => normalizer.apply(text),
            None => String::from(text),
        };
        let words = Words {
            rest: &normalized,
            whole: !self.bert_pre_tokenizer,
        };
        for word in words {
            if out.len() >= room {
                return;
            }
            self.model.tokenize_word(word, out, probe);
        }
    }

    fn assemble(&self, body: &[u32]) -> Encoding {
        let mut encoding = Encoding {
            ids: Vec::with_capacity(self.max_length),
            attention_mask: Vec::with_capacity(self.max_length),
            type_ids: Vec::with_capacity(self.max_length),
        };
        for piece in &self.template.pieces {
            match piece {
                Piece::Sequence { type_id } => {
                    body.iter().for_each(|&id| encoding.push(id, 1, *type_id));
                }
                Piece::Special { ids, type_id } => {
                    ids.iter().for_each(|&id| encoding.push(id, 1, *type_id));
                }
            }
        }
        for _ in encoding.ids.len()..self.max_length {
            encoding.push(self.pad_id, 0, 0);
        }
        encoding
    }
}
