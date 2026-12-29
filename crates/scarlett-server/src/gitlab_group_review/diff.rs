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

    let mut seen: Vec<&str> = Vec::with_capacity(count);
    let mut binaries = 0_usize;
    let mut patches: Vec<(&str, &str)> = Vec::with_capacity(count);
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

struct Parsed<'a> {
    name: &'a str,
    is_binary: bool,
}

fn parse_patch<'a>(patch: &'a str, seen: &mut Vec<&'a str>) -> Result<Parsed<'a>> {
    let name = header_path(patch)?;
    ensure!(name.len() <= MAX_PATH_BYTES, "path too long: {name:?}");
    ensure!(
        name.split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".."),
        "invalid path {name:?}"
    );
    ensure!(
        name.chars()
            .all(|c| c == ' ' || (!c.is_control() && !c.is_whitespace())),
        "non-printable path {name:?}"
    );
    ensure!(!seen.contains(&name), "duplicate path {name:?}");
    seen.push(name);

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

/// Extract the `b/` path from `diff --git a/<old> b/<new>`, matching the
/// Python header regex: only the first line is considered, and the first ` b/`
/// in it splits the two sides.
fn header_path(patch: &str) -> Result<&str> {
    let rest = patch
        .strip_prefix("diff --git a/")
        .ok_or_else(|| anyhow::anyhow!("missing diff header"))?;
    let line = rest.find('\n').map_or(rest, |end| &rest[..end]);
    let split = line
        .find(" b/")
        .filter(|&i| i > 0)
        .ok_or_else(|| anyhow::anyhow!("missing b/ path in diff header"))?;
    let name = &line[split + 3..];
    ensure!(!name.is_empty(), "empty b/ path in diff header");
    Ok(name)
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
