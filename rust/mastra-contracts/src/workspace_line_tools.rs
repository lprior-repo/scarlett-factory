//! Pure line processing utilities matching Mastra's pinned workspace contract.

use std::ops::ControlFlow;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineRange {
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtractedLines {
    pub content: String,
    pub lines: LineRange,
    pub total_lines: usize,
}

fn line_count(content: &str) -> usize {
    content.bytes().filter(|byte| *byte == b'\n').count() + 1
}

fn line_byte_span(content: &str, start: usize, end: usize, total: usize) -> Option<(usize, usize)> {
    let first_byte = if start == 1 {
        0
    } else {
        let newline_number = start.checked_sub(2)?;
        content
            .match_indices('\n')
            .nth(newline_number)?
            .0
            .checked_add(1)?
    };
    let after_last_byte = if end == total {
        content.len()
    } else {
        let newline_number = end.checked_sub(1)?;
        content.match_indices('\n').nth(newline_number)?.0
    };
    Some((first_byte, after_last_byte))
}

fn empty_extraction(total_lines: usize) -> ExtractedLines {
    ExtractedLines {
        content: String::new(),
        lines: LineRange { start: 0, end: 0 },
        total_lines,
    }
}

fn extract_with_bounds(content: &str, start: i128, end: Option<i128>) -> ExtractedLines {
    let total_lines = line_count(content);
    let total_as_i128 = i128::try_from(total_lines).map_or(i128::MAX, |value| value);
    let start_line = start.max(1);
    let end_line = end.map_or(total_as_i128, |value| value.min(total_as_i128));
    if start_line > end_line {
        return empty_extraction(total_lines);
    }

    let start_index = usize::try_from(start_line).map_or(total_lines, |value| value);
    let end_index = usize::try_from(end_line).map_or(total_lines, |value| value);
    let Some((first_byte, after_last_byte)) =
        line_byte_span(content, start_index, end_index, total_lines)
    else {
        return empty_extraction(total_lines);
    };
    let extracted = content
        .get(first_byte..after_last_byte)
        .map_or_else(String::new, str::to_owned);
    ExtractedLines {
        content: extracted,
        lines: LineRange {
            start: i64::try_from(start_line).map_or(i64::MAX, |value| value),
            end: i64::try_from(end_line).map_or(i64::MAX, |value| value),
        },
        total_lines,
    }
}

/// Extract 1-indexed inclusive lines; `None` means the original omitted argument.
pub fn extract_lines(
    content: &str,
    start_line: Option<i64>,
    end_line: Option<i64>,
) -> ExtractedLines {
    extract_with_bounds(
        content,
        i128::from(start_line.map_or(1, |value| value)),
        end_line.map(i128::from),
    )
}

/// Extract using the original 1-indexed offset/limit convention. A zero limit means unlimited.
pub fn extract_lines_with_limit(
    content: &str,
    offset: Option<i64>,
    limit: Option<i64>,
) -> ExtractedLines {
    let start = i128::from(offset.map_or(1, |value| value));
    let end = limit
        .filter(|value| *value != 0)
        .map(|value| start + i128::from(value) - 1);
    extract_with_bounds(content, start, end)
}

/// Format each `\n`-delimited line with the upstream padded line number prefix.
///
/// Numbering follows JavaScript's rounding when it crosses the safe-integer limit.
pub fn format_with_line_numbers(content: &str, start_line_number: Option<i64>) -> String {
    let start = start_line_number.map_or(1, |value| value) as f64;
    let mut number = ryu_js::Buffer::new();
    let last_line = start + line_count(content) as f64 - 1.0;
    let width = 6.max(number.format_finite(last_line).len() + 1);
    let mut output = String::with_capacity(content.len());
    for (index, line) in content.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let label = number.format_finite(start + index as f64);
        output.extend(std::iter::repeat_n(' ', width.saturating_sub(label.len())));
        output.push_str(label);
        output.push('→');
        output.push_str(line);
    }
    output
}

/// Convert a JavaScript UTF-16 code-unit index to a 1-indexed line number.
pub fn char_index_to_line_number(content: &str, char_index: i64) -> Option<usize> {
    let target = usize::try_from(char_index).ok()?;
    let scanned = content
        .chars()
        .try_fold((0usize, 1usize), |(position, line), character| {
            if position >= target {
                return ControlFlow::Break(Some(line));
            }
            let width = character.len_utf16();
            if target - position < width {
                return ControlFlow::Break(Some(line));
            }
            let Some(next_position) = position.checked_add(width) else {
                return ControlFlow::Break(None);
            };
            let next_line = if character == '\n' {
                let Some(next_line) = line.checked_add(1) else {
                    return ControlFlow::Break(None);
                };
                next_line
            } else {
                line
            };
            ControlFlow::Continue((next_position, next_line))
        });
    match scanned {
        ControlFlow::Break(result) => result,
        ControlFlow::Continue((position, line)) if position == target => Some(line),
        ControlFlow::Continue(_) => None,
    }
}

/// Convert a JavaScript UTF-16 half-open character range into a 1-indexed inclusive line range.
pub fn char_range_to_line_range(
    content: &str,
    start_char_index: i64,
    end_char_index: i64,
) -> Option<LineRange> {
    let start = char_index_to_line_number(content, start_char_index)?;
    let end_index = i128::from(end_char_index) - 1;
    let end_index = usize::try_from(end_index.max(0)).ok()?;
    let end = char_index_to_line_number(content, i64::try_from(end_index).ok()?)?;
    Some(LineRange {
        start: i64::try_from(start).ok()?,
        end: i64::try_from(end).ok()?,
    })
}

/// Count non-overlapping occurrences, matching JavaScript `indexOf` advancement.
pub fn count_occurrences(content: &str, search: &str) -> usize {
    if search.is_empty() {
        return 0;
    }
    content.match_indices(search).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_preserves_empty_and_trailing_lines_and_crlf_bytes() {
        assert_eq!(
            extract_lines("", None, None),
            ExtractedLines {
                content: String::new(),
                lines: LineRange { start: 1, end: 1 },
                total_lines: 1,
            }
        );
        assert_eq!(
            extract_lines("a\r\n\n", Some(2), None),
            ExtractedLines {
                content: "\n".to_owned(),
                lines: LineRange { start: 2, end: 3 },
                total_lines: 3,
            }
        );
        assert_eq!(extract_lines("a\r\nb", None, None).content, "a\r\nb");
    }

    #[test]
    fn extraction_clamps_or_returns_empty_for_extreme_bounds() {
        assert_eq!(
            extract_lines("a\nb", Some(i64::MIN), Some(i64::MAX)),
            ExtractedLines {
                content: "a\nb".to_owned(),
                lines: LineRange { start: 1, end: 2 },
                total_lines: 2,
            }
        );
        assert_eq!(
            extract_lines("a\nb", Some(i64::MAX), None),
            ExtractedLines {
                content: String::new(),
                lines: LineRange { start: 0, end: 0 },
                total_lines: 2,
            }
        );
        assert_eq!(
            extract_lines_with_limit("a\nb", Some(2), Some(0)).content,
            "b"
        );
        assert_eq!(
            extract_lines_with_limit("a\nb", Some(i64::MAX), Some(i64::MAX)).lines,
            LineRange { start: 0, end: 0 }
        );
    }

    #[test]
    fn format_matches_padded_prefixes_and_trailing_line_behavior() {
        assert_eq!(format_with_line_numbers("x\n", None), "     1→x\n     2→");
        assert_eq!(format_with_line_numbers("x", Some(999)), "   999→x");
        assert_eq!(format_with_line_numbers("", Some(10)), "    10→");
        assert_eq!(
            format_with_line_numbers("a\nb\nc", Some(9_007_199_254_740_991)),
            " 9007199254740991→a\n 9007199254740992→b\n 9007199254740992→c"
        );
    }

    #[test]
    fn character_offsets_follow_utf16_and_newline_boundary_semantics() {
        let text = "🦀x\ny";
        assert_eq!(char_index_to_line_number(text, 0), Some(1));
        assert_eq!(char_index_to_line_number(text, 1), Some(1));
        assert_eq!(char_index_to_line_number(text, 2), Some(1));
        assert_eq!(char_index_to_line_number(text, 4), Some(2));
        assert_eq!(char_index_to_line_number(text, 5), Some(2));
        assert_eq!(char_index_to_line_number(text, 6), None);
        assert_eq!(
            char_range_to_line_range(text, 0, 4),
            Some(LineRange { start: 1, end: 1 })
        );
        assert_eq!(char_range_to_line_range(text, -1, 2), None);
        assert_eq!(char_range_to_line_range(text, 0, i64::MAX), None);
    }

    #[test]
    fn occurrence_count_is_non_overlapping_and_empty_search_is_zero() {
        assert_eq!(count_occurrences("aaaaa", "aa"), 2);
        assert_eq!(count_occurrences("🦀🦀", "🦀"), 2);
        assert_eq!(count_occurrences("abc", ""), 0);
    }
    fn extraction_json(extraction: ExtractedLines) -> serde_json::Value {
        serde_json::json!({
            "content": extraction.content,
            "lines": {
                "start": extraction.lines.start,
                "end": extraction.lines.end,
            },
            "totalLines": extraction.total_lines,
        })
    }

    #[test]
    fn matches_executable_pinned_upstream_corpus() -> Result<(), Box<dyn std::error::Error>> {
        let corpus: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../parity/workspace_line_tools_original.json"))?;
        for entry in corpus {
            let name = entry["name"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("line fixture has no name"))?;
            if name == "ranges-and-counts" {
                let range = |value: Option<LineRange>| {
                    value.map(|value| serde_json::json!({"start": value.start, "end": value.end}))
                };
                assert_eq!(
                    entry["zeroRange"],
                    serde_json::json!(range(char_range_to_line_range("a\nb", 0, 0)))
                );
                assert_eq!(
                    entry["newlineRange"],
                    serde_json::json!(range(char_range_to_line_range("a\nb", 0, 2)))
                );
                assert_eq!(
                    entry["astralLength"],
                    serde_json::json!("🦀x\ny".encode_utf16().count())
                );
                assert_eq!(
                    entry["occurrences"],
                    serde_json::json!(count_occurrences("aaaaa 🦀🦀", "aa"))
                );
                assert_eq!(
                    entry["emptySearch"],
                    serde_json::json!(count_occurrences("hello", ""))
                );
                continue;
            }

            let input = entry["input"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("line fixture has no input"))?;
            assert_eq!(
                entry["defaultExtract"],
                extraction_json(extract_lines(input, None, None))
            );
            assert_eq!(
                entry["fullExtract"],
                extraction_json(extract_lines(input, Some(-5), Some(9_007_199_254_740_991)))
            );
            assert_eq!(
                entry["oversizedOffset"],
                extraction_json(extract_lines_with_limit(
                    input,
                    Some(9_007_199_254_740_991),
                    None
                ))
            );
            assert_eq!(
                entry["zeroLimit"],
                extraction_json(extract_lines_with_limit(input, Some(2), Some(0)))
            );
            assert_eq!(
                entry["formatted"],
                serde_json::json!(format_with_line_numbers(input, None))
            );
            let indices = (0..=input.encode_utf16().count())
                .map(|index| {
                    i64::try_from(index).map(|index| char_index_to_line_number(input, index))
                })
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(entry["indices"], serde_json::json!(indices));
        }
        Ok(())
    }
}
