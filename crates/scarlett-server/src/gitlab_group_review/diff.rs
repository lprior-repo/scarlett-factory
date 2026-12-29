//! Validated parsing and bounded batching of a GitLab `raw_diffs` payload.
//!
//! Faithful port of `parse` and `chunks` from `scripts/gitlab-local-review.py`:
//! the payload is rejected unless every file's header, hunk counts and trailing
//! newline agree, and fragments are cut on UTF-8 boundaries so each batch is
//! at most [`BATCH_LIMIT`] bytes. Anything suspicious fails closed.

use anyhow::{Context, Result, ensure};

use super::fragment::{BATCH_LIMIT, next_fragment};

/// Maximum payload size, mirroring `MAX_DIFF` in the Python helper.
const MAX_DIFF: usize = 12 * 1024 * 1024;
/// Maximum number of files, mirroring `MAX_FILES` in the Python helper.
const MAX_FILES: usize = 1000;
/// Maximum number of newlines, mirroring the guard in the Python helper.
const MAX_LINES: usize = 500_000;
/// Maximum number of batches, mirroring `MAX_BATCHES` in the Python helper.
const MAX_BATCHES: usize = 512;
/// Maximum path length in bytes, mirroring the guard in the Python helper.
const MAX_PATH_BYTES: usize = 4096;

/// Validate `raw` as the diff for exactly `count` files and split it into
/// batches. Each batch is a JSON array of `{"file", "offset", "fragment"}`
/// objects, where `offset` is the byte offset of the fragment within its
/// file's patch. Returns the batches and the number of binary markers seen.
pub(super) fn parse(raw: &str, count: usize) -> Result<(Vec<serde_json::Value>, usize)> {
    ensure!(raw.len() <= MAX_DIFF, "diff exceeds 12 MiB");
    ensure!(!raw.contains('\0'), "diff contains NUL");
    ensure!(raw.ends_with('\n'), "diff does not end with newline");
    ensure!(
        raw.bytes().filter(|&b| b == b'\n').count() <= MAX_LINES,
        "diff has too many lines"
    );
    ensure!(
        (1..=MAX_FILES).contains(&count),
        "invalid file count {count}"
    );
    ensure!(
        raw.starts_with("diff --git "),
        "diff does not start with a file header"
    );
    ensure!(
        raw.matches("\ndiff --git ").count() + 1 == count,
        "file header count does not match expected {count}"
    );

    let mut seen: Vec<String> = Vec::with_capacity(count);
    let mut binaries = 0_usize;
    let mut patches: Vec<(String, &str)> = Vec::with_capacity(count);
    for patch in split_patches(raw) {
        let path = parse_patch(patch, &mut seen)?;
        if path.is_binary {
            binaries += 1;
        }
        patches.push((path.name, patch));
    }
    ensure!(
        patches.len() == count,
        "parsed {} files, expected {count}",
        patches.len()
    );

    let mut batches: Vec<serde_json::Value> = Vec::new();
    let mut batch: Vec<serde_json::Value> = Vec::new();
    let mut size = 0_usize;
    for (path, patch) in patches {
        let mut rest = patch;
        let mut offset = 0_usize;
        while !rest.is_empty() {
            let part = next_fragment(rest);
            ensure!(!part.is_empty(), "could not cut a fragment from {path}");
            if !batch.is_empty() && size + part.len() > BATCH_LIMIT {
                batches.push(serde_json::Value::Array(std::mem::take(&mut batch)));
                size = 0;
            }
            batch.push(serde_json::json!({
                "file": path,
                "offset": offset,
                "fragment": part,
            }));
            size += part.len();
            offset += part.len();
            rest = &rest[part.len()..];
        }
    }
    if !batch.is_empty() {
        batches.push(serde_json::Value::Array(batch));
    }
    ensure!(
        !batches.is_empty() && batches.len() <= MAX_BATCHES,
        "diff produced {} batches",
        batches.len()
    );
    Ok((batches, binaries))
}

/// Split `raw` into per-file patches at line-initial `diff --git ` headers.
/// The caller guarantees the payload starts with such a header.
fn split_patches(raw: &str) -> Vec<&str> {
    let mut patches = Vec::new();
    let mut start = 0_usize;
    let mut offset = 0_usize;
    while let Some(newline) = raw[offset..].find('\n') {
        let end = offset + newline + 1;
        if end < raw.len() && raw[end..].starts_with("diff --git ") {
            patches.push(&raw[start..end]);
            start = end;
        }
        offset = end;
    }
    patches.push(&raw[start..]);
    patches
}

struct Parsed {
    name: String,
    is_binary: bool,
}

fn parse_patch(patch: &str, seen: &mut Vec<String>) -> Result<Parsed> {
    let name = header_path(patch)?;
    ensure!(name.len() <= MAX_PATH_BYTES, "path too long: {name:?}");
    ensure!(
        name.split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".."),
        "invalid path {name:?}"
    );
    ensure!(
        name.chars().all(valid_path_char),
        "non-printable path {name:?}"
    );
    ensure!(
        !seen.iter().any(|path| path == &name),
        "duplicate path {name:?}"
    );
    seen.push(name.clone());

    // Lines after the header, without the trailing newline.
    let body = patch[..patch.len() - 1]
        .split('\n')
        .skip(1)
        .collect::<Vec<_>>();
    let mut old = 0_usize;
    let mut new = 0_usize;
    let mut changed = empty_blob_change(&body);
    let mut is_binary = false;
    for line in &body {
        if let Some(rest) = line.strip_prefix("@@ ") {
            ensure!(old == 0 && new == 0, "hunk header inside a hunk in {name}");
            let (next_old, next_new) =
                parse_hunk_header(rest).with_context(|| format!("bad hunk header in {name}"))?;
            ensure!(next_old != 0 || next_new != 0, "empty hunk in {name}");
            old = next_old;
            new = next_new;
        } else if *line == "\\ No newline at end of file" {
            continue;
        } else if old != 0 || new != 0 {
            let marker = line.as_bytes().first().copied();
            ensure!(
                matches!(marker, Some(b' ' | b'-' | b'+')),
                "bad hunk line in {name}: {line:?}"
            );
            changed |= marker == Some(b'+') || marker == Some(b'-');
            old = old
                .checked_sub(usize::from(marker != Some(b'+')))
                .ok_or_else(|| anyhow::anyhow!("hunk overruns old side in {name}"))?;
            new = new
                .checked_sub(usize::from(marker != Some(b'-')))
                .ok_or_else(|| anyhow::anyhow!("hunk overruns new side in {name}"))?;
        } else if is_binary_line(line) {
            is_binary = true;
            changed = true;
        } else if line.starts_with("rename to ")
            || line.starts_with("new mode ")
            || line.starts_with("copy to ")
        {
            changed = true;
        } else {
            ensure!(
                [
                    "index ",
                    "--- ",
                    "+++ ",
                    "new file mode ",
                    "deleted file mode ",
                    "old mode ",
                    "similarity index ",
                    "rename from ",
                    "copy from ",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix)),
                "unexpected line in {name}: {line:?}"
            );
        }
    }
    ensure!(changed, "no change recorded for {name}");
    ensure!(old == 0 && new == 0, "truncated hunk in {name}");
    Ok(Parsed { name, is_binary })
}

/// Extract the decoded new path from a Git generated header.
fn header_path(patch: &str) -> Result<String> {
    let line = patch
        .strip_prefix("diff --git ")
        .and_then(|rest| rest.lines().next())
        .ok_or_else(|| anyhow::anyhow!("missing diff header"))?;
    ensure!(
        line.len() <= 2 * (MAX_PATH_BYTES * 4 + 4) + 1,
        "diff header too long"
    );
    if line.starts_with('"') {
        let (old, used) = decode_quoted_token(line)?;
        let rest = line[used..]
            .strip_prefix(' ')
            .ok_or_else(|| anyhow::anyhow!("missing second path"))?;
        let (new, end) = if rest.starts_with('"') {
            decode_quoted_token(rest)?
        } else {
            (rest.as_bytes().to_vec(), rest.len())
        };
        ensure!(end == rest.len(), "malformed quoted path");
        let _old = path_from_bytes(old, b'a')?;
        return path_from_bytes(new, b'b');
    }
    if let Some(rest) = line.strip_prefix("a/") {
        if let Some((old, new)) = rest.split_once(" b/") {
            if !new.contains(" b/") {
                ensure!(!old.is_empty() && !new.is_empty(), "empty diff path");
                if new.starts_with('"') {
                    let (decoded, end) = decode_quoted_token(new)?;
                    ensure!(end == new.len(), "malformed quoted path");
                    return path_from_bytes(decoded, b'b');
                }
                return Ok(new.to_owned());
            }
        }
    }
    let mut separators = line.match_indices(" b/").map(|(i, _)| i);
    let first = separators
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing b/ path"))?;
    let mut midpoint = None;
    if let Some((left, right)) = line.split_at_checked(line.len() / 2) {
        if let Some(pos) = left.rfind(" b/") {
            if pos + 3 == left.len() {
                let old = left.strip_prefix("a/");
                let new = right.strip_prefix("b/");
                if let (Some(old), Some(new)) = (old, new) {
                    if old == new {
                        midpoint = Some(new);
                    }
                }
            }
        }
    }
    if let Some(path) = midpoint {
        return Ok(path.to_owned());
    }
    let body = patch
        .lines()
        .skip(1)
        .take_while(|line| !line.starts_with("@@ "));
    let mut chosen = None;
    let mut ambiguous = false;
    for split in std::iter::once(first).chain(separators) {
        let Some(old) = line[..split].strip_prefix("a/") else {
            continue;
        };
        let Some(new) = line[split + 1..].strip_prefix("b/") else {
            continue;
        };
        let matched = body
            .clone()
            .any(|entry| matches_line(entry, old, new, true))
            && body
                .clone()
                .any(|entry| matches_line(entry, old, new, false));
        if matched {
            if chosen.is_some() {
                ambiguous = true;
            } else {
                chosen = Some(new);
            }
        }
    }
    ensure!(!ambiguous, "ambiguous diff path");
    chosen
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("ambiguous diff path"))
}

fn matches_line(line: &str, old: &str, new: &str, old_side: bool) -> bool {
    if old_side {
        line.strip_prefix("rename from ") == Some(old)
            || line.strip_prefix("copy from ") == Some(old)
            || line.strip_prefix("--- a/") == Some(old)
    } else {
        line.strip_prefix("rename to ") == Some(new)
            || line.strip_prefix("copy to ") == Some(new)
            || line.strip_prefix("+++ b/") == Some(new)
    }
}

fn decode_quoted_token(input: &str) -> Result<(Vec<u8>, usize)> {
    let bytes = input.as_bytes();
    ensure!(bytes.first() == Some(&b'"'), "malformed quoted path");
    let mut out = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Ok((out, i + 1)),
            b'\\' => {
                i += 1;
                ensure!(i < bytes.len(), "unterminated escape");
                match bytes[i] {
                    b'"' | b'\\' => out.push(bytes[i]),
                    b'0'..=b'7' => {
                        ensure!(
                            i + 2 < bytes.len()
                                && (b'0'..=b'7').contains(&bytes[i + 1])
                                && (b'0'..=b'7').contains(&bytes[i + 2]),
                            "bad octal escape"
                        );
                        let value = (bytes[i] - b'0') as u16 * 64
                            + (bytes[i + 1] - b'0') as u16 * 8
                            + (bytes[i + 2] - b'0') as u16;
                        ensure!(value <= 255, "octal overflow");
                        out.push(value as u8);
                        i += 2
                    }
                    _ => return Err(anyhow::anyhow!("unknown escape")),
                }
            }
            b => out.push(b),
        };
        i += 1;
    }
    Err(anyhow::anyhow!("unterminated quoted path"))
}

fn path_from_bytes(mut bytes: Vec<u8>, prefix: u8) -> Result<String> {
    let expected = [prefix, b'/'];
    ensure!(bytes.starts_with(&expected), "bad path prefix");
    bytes.drain(..2);
    ensure!(!bytes.is_empty(), "empty path");
    String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("path is not UTF-8"))
}

fn path_from_unquoted(side: &str, prefix: u8) -> Result<String> {
    side.strip_prefix(&format!("{prefix}/"))
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("malformed path"))
}

fn valid_path_char(c: char) -> bool {
    c == ' '
        || (!c.is_control()
            && !c.is_whitespace()
            && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{2028}' | '\u{2029}'))
}

fn decode_header_side(side: &str, prefix: u8) -> Result<Option<String>> {
    let quoted = side.starts_with('"');
    let (decoded, rest) = if quoted {
        decode_quoted(side)?
    } else {
        (side.as_bytes().to_vec(), "")
    };
    ensure!(rest.is_empty(), "malformed quoted path");
    let mut path = String::from_utf8(decoded).map_err(|_| anyhow::anyhow!("path is not UTF-8"))?;
    let expected = format!("{}/", prefix as char);
    if !path.starts_with(&expected) {
        return Ok(None);
    }
    path.drain(..2);
    ensure!(!path.is_empty(), "empty diff path");
    Ok(Some(path))
}

fn decode_quoted(input: &str) -> Result<(Vec<u8>, &str)> {
    let bytes = input.as_bytes();
    ensure!(bytes.first() == Some(&b'"'), "malformed quoted path");
    let mut out = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Ok((out, &input[i + 1..])),
            b'\\' => {
                i += 1;
                ensure!(i < bytes.len(), "unterminated path escape");
                match bytes[i] {
                    b'"' | b'\\' => out.push(bytes[i]),
                    b'0'..=b'7' => {
                        ensure!(
                            i + 2 < bytes.len()
                                && bytes[i + 1].is_ascii_digit()
                                && bytes[i + 1] <= b'7'
                                && bytes[i + 2].is_ascii_digit()
                                && bytes[i + 2] <= b'7',
                            "malformed octal path escape"
                        );
                        let value = (bytes[i] - b'0') as u16 * 64
                            + (bytes[i + 1] - b'0') as u16 * 8
                            + (bytes[i + 2] - b'0') as u16;
                        ensure!(
                            value <= u16::from(u8::MAX),
                            "octal path escape overflows byte"
                        );
                        out.push(value as u8);
                        i += 2;
                    }
                    _ => ensure!(false, "unknown path escape"),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    Err(anyhow::anyhow!("unterminated quoted path"))
}

fn evidence_score(body: &[&str], old: &str, new: &str) -> usize {
    let old_ok = [
        format!("--- a/{old}"),
        format!("rename from {old}"),
        format!("copy from {old}"),
    ];
    let new_ok = [
        format!("+++ b/{new}"),
        format!("rename to {new}"),
        format!("copy to {new}"),
    ];
    body.iter()
        .filter(|line| old_ok.iter().any(|prefix| *line == prefix))
        .count()
        + body
            .iter()
            .filter(|line| new_ok.iter().any(|prefix| *line == prefix))
            .count()
}

/// Parse `-<n>[,<m>] +<n>[,<m>] @@`, mirroring the Python hunk regex. Counts
/// default to 1 when the `,<m>` part is omitted. Matching stops after `@@`,
/// as `re.match` does in the Python helper.
fn parse_hunk_header(rest: &str) -> Result<(usize, usize)> {
    let (old, rest) = parse_count(
        rest.strip_prefix('-')
            .ok_or_else(|| anyhow::anyhow!("missing -"))?,
    )?;
    let (new, rest) = parse_count(
        rest.strip_prefix(" +")
            .ok_or_else(|| anyhow::anyhow!("missing +"))?,
    )?;
    ensure!(rest.starts_with(" @@"), "hunk header missing closing @@");
    Ok((old, new))
}

fn parse_count(text: &str) -> Result<(usize, &str)> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    ensure!(!digits.is_empty(), "missing hunk count");
    let first: usize = digits
        .parse()
        .map_err(|_| anyhow::anyhow!("hunk count overflows"))?;
    let mut rest = &text[digits.len()..];
    if let Some(after) = rest.strip_prefix(',') {
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        ensure!(!digits.is_empty(), "missing hunk count after comma");
        rest = &after[digits.len()..];
        let second: usize = digits
            .parse()
            .map_err(|_| anyhow::anyhow!("hunk count overflows"))?;
        Ok((second, rest))
    } else {
        // The Python regex supplies a default group value of "1" when the
        // comma/count is absent; the first number is only the line start.
        let _ = first;
        Ok((1, rest))
    }
}

/// The empty-blob shortcut: a new or deleted empty file has no hunks, just a
/// mode line and an `index <zeros>..<e69de29…>` (or the reverse) line.
fn empty_blob_change(lines: &[&str]) -> bool {
    lines.len() == 2
        && (lines[0].starts_with("new file mode ") || lines[0].starts_with("deleted file mode "))
        && lines[1]
            .strip_prefix("index ")
            .is_some_and(empty_blob_index)
}

fn empty_blob_index(text: &str) -> bool {
    let Some((left, right)) = text.split_once("..") else {
        return false;
    };
    let zeros = |s: &str| !s.is_empty() && s.bytes().all(|b| b == b'0');
    let empty_blob = |s: &str| {
        s.strip_prefix("e69de29").is_some_and(|suffix| {
            suffix
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    };
    (zeros(left) && empty_blob(right)) || (empty_blob(left) && zeros(right))
}

fn is_binary_line(line: &str) -> bool {
    line.len() > "Binary files ".len() + " differ".len()
        && line.starts_with("Binary files ")
        && line.ends_with(" differ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn fragments(batches: &[Value]) -> Vec<(String, usize, String)> {
        batches
            .iter()
            .flat_map(|batch| batch.as_array().expect("batch is an array").iter())
            .map(|part| {
                (
                    part["file"].as_str().expect("file").to_owned(),
                    part["offset"].as_u64().expect("offset") as usize,
                    part["fragment"].as_str().expect("fragment").to_owned(),
                )
            })
            .collect()
    }

    fn reassemble(batches: &[Value]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (file, _, fragment) in fragments(batches) {
            match out.last_mut() {
                Some((last_file, text)) if *last_file == file => text.push_str(&fragment),
                _ => out.push((file, fragment)),
            }
        }
        out
    }

    fn one_file_patch(line: &str) -> String {
        format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n{line}\n")
    }

    #[test]
    fn basic_change() {
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-old\n+new\n";
        let (batches, binaries) = parse(raw, 1).unwrap();
        assert_eq!(binaries, 0);
        let parts = fragments(&batches);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].0, "f");
        assert_eq!(parts[0].1, 0);
        assert_eq!(parts[0].2, raw);
        assert_eq!(reassemble(&batches), vec![("f".to_owned(), raw.to_owned())]);
    }

    #[test]
    fn hunk_counts_and_no_newline_marker() {
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -2,2 +2,2 @@ fn x\n ctx\n-old\n+new\n\\ No newline at end of file\n";
        let (batches, _) = parse(raw, 1).unwrap();
        assert_eq!(reassemble(&batches), vec![("f".to_owned(), raw.to_owned())]);
    }

    #[test]
    fn new_file_hunk_with_zero_old_count() {
        let raw = "diff --git a/new b/new\nnew file mode 100644\nindex 0000000..1234567\n--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+hello\n";
        let (batches, _) = parse(raw, 1).unwrap();
        assert_eq!(
            reassemble(&batches),
            vec![("new".to_owned(), raw.to_owned())]
        );
    }

    #[test]
    fn binary_and_empty_blob_files() {
        let raw = "diff --git a/p b/p\nBinary files a/p and b/p differ\n\
                   diff --git a/e b/e\nnew file mode 100644\nindex 0000000..e69de29\n";
        let (batches, binaries) = parse(raw, 2).unwrap();
        assert_eq!(binaries, 1);
        assert_eq!(
            reassemble(&batches),
            vec![
                (
                    "p".to_owned(),
                    "diff --git a/p b/p\nBinary files a/p and b/p differ\n".to_owned()
                ),
                (
                    "e".to_owned(),
                    "diff --git a/e b/e\nnew file mode 100644\nindex 0000000..e69de29\n".to_owned()
                )
            ]
        );
    }

    #[test]
    fn deleted_empty_blob_is_a_change() {
        let raw = "diff --git a/e b/e\ndeleted file mode 100644\nindex e69de29..0000000\n";
        parse(raw, 1).unwrap();
    }

    #[test]
    fn rename_only_patch_is_a_change() {
        let raw = "diff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\n";
        parse(raw, 1).unwrap();
    }

    #[test]
    fn malformed_empty_blob_index_rejected() {
        let raw = "diff --git a/e b/e\nnew file mode 100644\nindex 0000000..1234567\n";
        assert!(parse(raw, 1).is_err());
    }

    #[test]
    fn long_line_splits_on_newline_with_byte_offsets() {
        // 100_000-byte changed lines force several fragments.
        let line = "x".repeat(100_000);
        let raw = format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-{line}\n+{line}\n");
        let (batches, _) = parse(&raw, 1).unwrap();
        let parts = fragments(&batches);
        assert!(parts.len() >= 3, "expected splits, got {}", parts.len());
        let mut offset = 0_usize;
        for (_, part_offset, fragment) in &parts {
            assert_eq!(*part_offset, offset);
            assert!(fragment.len() <= BATCH_LIMIT);
            offset += fragment.len();
        }
        assert_eq!(offset, raw.len());
        assert_eq!(reassemble(&batches), vec![("f".to_owned(), raw)]);
    }

    #[test]
    fn multibyte_line_never_splits_a_character() {
        let line = "é".repeat(40_000);
        let raw = format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-{line}\n+{line}\n");
        let (batches, _) = parse(&raw, 1).unwrap();
        for (_, _, fragment) in fragments(&batches) {
            assert!(fragment.len() <= BATCH_LIMIT);
        }
        assert_eq!(reassemble(&batches), vec![("f".to_owned(), raw)]);
    }

    #[test]
    fn fragments_do_not_exceed_batch_when_batching_across_files() {
        // ~40 kB per file: each file fits one fragment and one batch.
        let mut raw = String::new();
        for i in 0..5 {
            raw.push_str(&format!(
                "diff --git a/f{i} b/f{i}\n--- a/f{i}\n+++ b/f{i}\n@@ -1 +1 @@\n-{}\n+{}\n",
                "y".repeat(20_000),
                "z".repeat(20_000)
            ));
        }
        let (batches, _) = parse(&raw, 5).unwrap();
        for batch in &batches {
            let total: usize = batch
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part["fragment"].as_str().unwrap().len())
                .sum();
            assert!(total <= BATCH_LIMIT);
        }
        assert_eq!(batches.len(), 5);
    }

    #[test]
    fn truncated_diff_rejected() {
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-old\n+new\n";
        assert!(parse(&raw[..raw.len() - 5], 1).is_err());
        assert!(parse(&raw[..raw.len() - 1], 1).is_err());
    }

    #[test]
    fn hunk_count_mismatch_rejected() {
        // Declares two old lines but only consumes one.
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -2 +1 @@\n-old\n";
        assert!(parse(raw, 1).is_err());
        // Over-consumes the new side.
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n+new\n+extra\n";
        assert!(parse(raw, 1).is_err());
    }

    #[test]
    fn nested_hunk_and_bad_lines_rejected() {
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n@@ -1 +1 @@\n-x\n+y\n";
        assert!(parse(raw, 1).is_err());
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n?bad\n";
        assert!(parse(raw, 1).is_err());
    }

    #[test]
    fn file_count_mismatch_rejected() {
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-old\n+new\n";
        assert!(parse(raw, 2).is_err());
        assert!(parse(raw, 0).is_err());
        let two = format!("{raw}diff --git a/g b/g\n--- a/g\n+++ b/g\n@@ -1 +1 @@\n-a\n+b\n");
        assert!(parse(&two, 1).is_err());
    }

    #[test]
    fn duplicate_and_unsafe_paths_rejected() {
        let dup = "diff --git a/f b/f\nBinary files a/f and b/f differ\n\
                   diff --git a/f b/f\nBinary files a/f and b/f differ\n";
        assert!(parse(dup, 2).is_err());
        for path in ["../evil", "a/../evil", "/abs", "a//b", ".", ""] {
            let raw = format!(
                "diff --git a/{path} b/{path}\nBinary files a/{path} and b/{path} differ\n"
            );
            assert!(parse(&raw, 1).is_err(), "path {path:?}");
        }
        let tabbed = "diff --git a/a\tb b/a\tb\nBinary files a/a\tb and b/a\tb differ\n";
        assert!(parse(tabbed, 1).is_err());
    }

    #[test]
    fn unchanged_file_rejected() {
        let raw = "diff --git a/f b/f\nindex 1111111..2222222 100644\n";
        assert!(parse(raw, 1).is_err());
    }

    #[test]
    fn quoted_utf8_escaped_paths_preserve_identity() {
        let raw = r##"diff --git "a/dir/na\303\251me\"q\\x b/file" "b/dir/na\303\251me\"q\\x b/file"
Binary files "a/dir/na\303\251me\"q\\x b/file" and "b/dir/na\303\251me\"q\\x b/file" differ
"##;
        let (batches, _) = parse(raw, 1).unwrap();
        assert_eq!(fragments(&batches)[0].0, "dir/naéme\"q\\x b/file");
    }

    #[test]
    fn ambiguous_quoted_split_is_rejected() {
        let raw = "diff --git a/x b/a b/y\nBinary files a/x and b/a b/y differ\n";
        assert!(parse(raw, 1).is_err());
    }

    #[test]
    fn malformed_headers_rejected() {
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1\n-x\n+y\n";
        assert!(parse(raw, 1).is_err());
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -x +1 @@\n-x\n+y\n";
        assert!(parse(raw, 1).is_err());
        let raw = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -0,0 +0,0 @@\n";
        assert!(parse(raw, 1).is_err());
        let raw = "diff --git a/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-x\n+y\n";
        assert!(parse(raw, 1).is_err());
    }

    #[test]
    fn nul_and_too_many_lines_rejected() {
        let raw = "diff --git a/f b/f\nBinary files a/f and b/f differ\0\n";
        assert!(parse(raw, 1).is_err());
        let raw = format!("diff --git a/f b/f\n{}", "x\n".repeat(500_001));
        assert!(parse(&raw, 1).is_err());
    }

    #[test]
    fn oversized_diff_rejected() {
        let raw = format!("diff --git a/f b/f\n{}", "x".repeat(MAX_DIFF));
        assert!(parse(&raw, 1).is_err());
    }

    #[test]
    fn batch_limit_enforced() {
        // Each patch is one 48_001-byte context line: it splits into a
        // 48_000-byte fragment and a 1-byte remainder, i.e. two batches.
        let patch = |i: usize| {
            format!(
                "diff --git a/f{i} b/f{i}\n--- a/f{i}\n+++ b/f{i}\n@@ -1 +1 @@\n-{}\n+{}\n",
                "x".repeat(24_000),
                "y".repeat(24_000)
            )
        };
        let raw: String = (0..256).map(patch).collect();
        let (batches, _) = parse(&raw, 256).unwrap();
        assert_eq!(batches.len(), 512);
        let raw: String = (0..257).map(patch).collect();
        assert!(parse(&raw, 257).is_err());
    }
}
