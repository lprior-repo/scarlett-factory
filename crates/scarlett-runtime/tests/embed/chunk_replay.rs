use scarlett_runtime::embed::document::{Document, DocumentFormat, DocumentError, MAX_CHUNKS};
use std::num::NonZeroUsize;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn chunks(input: &str, limit: usize) -> Result<Vec<String>, DocumentError> {
    Document::ingest(input.to_owned(), DocumentFormat::PlainText)?
        .chunks(NonZeroUsize::new(limit).ok_or(DocumentError::InvalidChunkSize)?)
}

#[test]
fn chunking_obeys_limits_whitespace_and_surrogate_boundaries() -> TestResult {
    assert_eq!(chunks("abcde", 2)?, ["ab", "cd", "e"]);
    assert_eq!(chunks("a	 b
c", 3)?, ["a b", "c"]);
    assert_eq!(chunks("😀😀😀😀😀", 5)?, ["😀😀", "😀😀", "😀"]);
    assert_eq!(chunks("a😀b", 2)?, ["a", "😀", "b"]);
    assert_eq!(chunks("a﻿b c", 3)?, ["a b", "c"]);
    Ok(())
}

#[test]
fn document_rejects_invalid_size_and_excessive_chunk_count() -> TestResult {
    assert!(matches!(chunks("😀", 1), Err(DocumentError::InvalidChunkSize)));
    assert_eq!(chunks(&"ab".repeat(MAX_CHUNKS), 2)?.len(), MAX_CHUNKS);
    assert!(matches!(chunks(&"ab".repeat(MAX_CHUNKS + 1), 2), Err(DocumentError::TooManyChunks)));
    Ok(())
}
