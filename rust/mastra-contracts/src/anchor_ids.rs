#![forbid(unsafe_code)]

//! Pure native port of Mastra's ephemeral observational-memory anchor helpers.
//!
//! Pinned source: `packages/memory/src/processors/observational-memory/anchor-ids.ts`
//! at Mastra revision `f342fd8c07f68339b254d15efa4ce91028efb116`.
/// Return the anchor ID at byte zero of a line, if the ID is well formed.
#[must_use]
pub fn parse_anchor_id(line: &str) -> Option<&str> {
    anchor_id_end(line)?;
    let close = line.find(']')?;
    line.get(1..close)
}

/// Add ephemeral ordinal anchors to observation lines.
#[must_use]
pub fn inject_anchor_ids(observations: &str) -> String {
    if observations.is_empty() {
        return observations.to_owned();
    }

    let mut top_level = 0usize;
    let mut nested = 0usize;
    let mut changed = false;
    let mut output = String::with_capacity(observations.len());
    observations
        .split('\n')
        .enumerate()
        .for_each(|(index, line)| {
            if index > 0 {
                output.push('\n');
            }
            if !should_anchor_line(line) {
                output.push_str(line);
                return;
            }

            let indentation = leading_whitespace_len(line);
            let depth = line.get(..indentation).map_or(0, |prefix| {
                prefix
                    .chars()
                    .map(|ch| if ch == '\t' { 2 } else { 1 })
                    .sum::<usize>()
                    / 2
            });
            if depth == 0 {
                top_level = top_level.saturating_add(1);
                nested = 0;
            } else {
                if top_level == 0 {
                    top_level = 1;
                }
                nested = nested.saturating_add(1);
            }
            changed = true;
            let id = if nested == 0 {
                format!("O{top_level}")
            } else {
                format!("O{top_level}-N{nested}")
            };
            if let Some(prefix) = line.get(..indentation) {
                output.push_str(prefix);
            }
            output.push('[');
            output.push_str(&id);
            output.push_str("] ");
            if let Some(rest) = line.get(indentation..) {
                output.push_str(rest);
            }
        });
    if changed {
        output
    } else {
        observations.to_owned()
    }
}

/// Remove valid ephemeral anchor prefixes while preserving line breaks and indentation.
#[must_use]
pub fn strip_ephemeral_anchor_ids(observations: &str) -> String {
    if observations.is_empty() {
        return observations.to_owned();
    }
    let mut changed = false;
    let mut output = String::with_capacity(observations.len());
    observations
        .split('\n')
        .enumerate()
        .for_each(|(index, line)| {
            if index > 0 {
                output.push('\n');
            }
            let indent = leading_whitespace_len(line);
            let rest = line.get(indent..).map_or("", |value| value);
            let Some(marker_end) = anchor_id_end(rest) else {
                output.push_str(line);
                return;
            };
            changed = true;
            let after_marker = rest.get(marker_end..).map_or("", |value| value);
            let content =
                after_marker.trim_start_matches(|ch: char| ch != '\n' && ch.is_whitespace());
            if let Some(prefix) = line.get(..indent) {
                output.push_str(prefix);
            }
            output.push_str(content);
        });
    if changed {
        output
    } else {
        observations.to_owned()
    }
}

fn anchor_id_end(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    if bytes.first().copied() != Some(b'[') || bytes.get(1).copied() != Some(b'O') {
        return None;
    }
    let digits_start = 2usize;
    let top_digits_end = ascii_digits_end(bytes, digits_start);
    if top_digits_end == digits_start {
        return None;
    }
    let id_end = if bytes.get(top_digits_end..top_digits_end.saturating_add(2)) == Some(b"-N") {
        let nested_end = ascii_digits_end(bytes, top_digits_end.saturating_add(2));
        if nested_end == top_digits_end.saturating_add(2) {
            return None;
        }
        nested_end
    } else {
        top_digits_end
    };
    if bytes.get(id_end).copied() != Some(b']') {
        return None;
    }
    let mut end = id_end.saturating_add(1);
    while line
        .get(end..)
        .and_then(|tail| tail.chars().next())
        .is_some_and(char::is_whitespace)
    {
        let width = line
            .get(end..)
            .and_then(|tail| tail.chars().next())
            .map_or(0, char::len_utf8);
        end = end.saturating_add(width);
    }
    Some(end)
}

fn ascii_digits_end(bytes: &[u8], start: usize) -> usize {
    bytes.get(start..).map_or(start, |tail| {
        tail.iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
            .saturating_add(start)
    })
}

fn leading_whitespace_len(line: &str) -> usize {
    line.char_indices()
        .find_map(|(index, ch)| (!ch.is_whitespace()).then_some(index))
        .map_or(line.len(), |index| index)
}

fn should_anchor_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || parse_anchor_id(trimmed).is_some() {
        return false;
    }
    if trimmed
        .strip_prefix("Date:")
        .is_some_and(|tail| tail.chars().next().is_some_and(char::is_whitespace))
    {
        return false;
    }
    if is_xml_tag(trimmed) || is_group_heading(trimmed) || is_group_metadata(trimmed) {
        return false;
    }
    true
}

fn is_xml_tag(line: &str) -> bool {
    let bytes = line.as_bytes();
    if bytes.first().copied() != Some(b'<') || bytes.last().copied() != Some(b'>') {
        return false;
    }
    let body = line
        .get(1..line.len().saturating_sub(1))
        .map_or("", |value| value);
    let body = body.strip_prefix('/').map_or(body, |value| value);
    body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
}

fn is_group_heading(line: &str) -> bool {
    line.strip_prefix("##")
        .filter(|tail| tail.chars().next().is_some_and(char::is_whitespace))
        .map(str::trim_start)
        .and_then(|tail| tail.strip_prefix("Group"))
        .filter(|tail| tail.chars().next().is_some_and(char::is_whitespace))
        .map(str::trim_start)
        .and_then(|tail| tail.strip_prefix('`'))
        .and_then(|tail| tail.strip_suffix('`'))
        .is_some_and(|group| !group.is_empty() && !group.contains('`'))
}

fn is_group_metadata(line: &str) -> bool {
    line.strip_prefix("_range:")
        .map(str::trim_start)
        .and_then(|tail| tail.strip_prefix('`'))
        .and_then(|tail| tail.strip_suffix("`_"))
        .is_some_and(|value| !value.contains('`'))
}

#[cfg(test)]
mod tests {
    use super::{inject_anchor_ids, parse_anchor_id, strip_ephemeral_anchor_ids};

    #[test]
    fn preserves_spacing_variants_of_group_metadata() {
        let input = "##   Group   `x`  \n_range: `x`_\n[O1] content";
        assert_eq!(inject_anchor_ids(input), input);
    }

    #[test]
    fn pinned_observations_anchor_contract() {
        let cases = [
            (
                "no markers",
                "Alpha\n  child\nDate: today\n\nOmega",
                "[O1] Alpha\n  [O1-N1] child\nDate: today\n\n[O2] Omega",
            ),
            (
                "mixed markers",
                "[O8] Existing\nRoot\n  child\n    grandchild\nOther\n  child2",
                "[O8] Existing\n[O1] Root\n  [O1-N1] child\n    [O1-N2] grandchild\n[O2] Other\n  [O2-N1] child2",
            ),
            (
                "malformed lines",
                "[O] malformed\n[O1-N] malformed nested\n [O2x] malformed suffix\nDate:\n<foo>\n## Group `x`\n_range: `x`",
                "[O1] [O] malformed\n[O2] [O1-N] malformed nested\n [O3] [O2x] malformed suffix\n[O4] Date:\n<foo>\n## Group `x`\n[O5] _range: `x`",
            ),
            (
                "multiple blocks",
                "First\n\nSecond\nDate: x\nThird",
                "[O1] First\n\n[O2] Second\nDate: x\n[O3] Third",
            ),
            (
                "CRLF",
                "Root\r\n  Child\r\nDate: now\r\nNext",
                "[O1] Root\r\n  [O1-N1] Child\r\nDate: now\r\n[O2] Next",
            ),
            (
                "Unicode",
                "日本語 🌱\n  café é\n🧠 end",
                "[O1] 日本語 🌱\n  [O1-N1] café é\n[O2] 🧠 end",
            ),
        ];
        cases.iter().for_each(|(name, input, expected)| {
            assert_eq!(inject_anchor_ids(input), *expected, "{name}");
            let stripped = if *name == "mixed markers" {
                "Existing\nRoot\n  child\n    grandchild\nOther\n  child2"
            } else {
                input
            };
            assert_eq!(strip_ephemeral_anchor_ids(expected), stripped, "{name}");
        });
    }

    #[test]
    fn parser_accepts_only_well_formed_ascii_ids_at_line_start() {
        assert_eq!(parse_anchor_id("[O12] x"), Some("O12"));
        assert_eq!(parse_anchor_id("[O12-N3] x"), Some("O12-N3"));
        assert_eq!(parse_anchor_id(" [O12] x"), None);
        assert_eq!(parse_anchor_id("[O1-N] x"), None);
    }
    #[test]
    fn pinned_oracle_records_match_all_operations() -> Result<(), Box<dyn std::error::Error>> {
        let records = include_str!("../parity/anchor_ids.jsonl")
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(records.len(), 6, "oracle record count changed");
        records.iter().try_for_each(|record| {
            let input = record
                .get("input")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| std::io::Error::other("invalid anchor oracle input"))?;
            assert_eq!(
                serde_json::json!(inject_anchor_ids(input)),
                record["injected"]
            );
            assert_eq!(
                serde_json::json!(strip_ephemeral_anchor_ids(input)),
                record["stripped"]
            );
            record
                .get("parse")
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| std::io::Error::other("invalid anchor oracle parse cases"))?
                .iter()
                .for_each(|(line, expected)| {
                    assert_eq!(
                        serde_json::json!(parse_anchor_id(line)),
                        *expected,
                        "{line}"
                    );
                });
            Ok::<(), std::io::Error>(())
        })?;
        Ok(())
    }
}
