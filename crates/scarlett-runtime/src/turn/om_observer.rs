use regex::Regex;
use std::borrow::Cow;

const MAX_OBSERVATION_LINE_UNITS: usize = 10_000;
const TRUNCATION_MARK: &str = " \u{2026} [truncated]";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObserverOutput {
    pub observations: String,
    pub current_task: Option<String>,
    pub suggested_continuation: Option<String>,
    pub thread_title: Option<String>,
}

#[derive(Default)]
struct MemorySections {
    observations: String,
    current_task: String,
    suggested_response: String,
    thread_title: String,
}

pub fn parse_observer_output(output: &str) -> Result<ObserverOutput, regex::Error> {
    let stripped = strip_extracted_values(output)?;
    let parsed = parse_memory_section_xml(&stripped)?;
    Ok(ObserverOutput {
        observations: sanitize_observation_lines(&parsed.observations),
        current_task: non_empty(parsed.current_task),
        suggested_continuation: non_empty(parsed.suggested_response),
        thread_title: non_empty(parsed.thread_title),
    })
}

fn non_empty(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}

fn strip_extracted_values(output: &str) -> Result<Cow<'_, str>, regex::Error> {
    let re = Regex::new(r"(?i)[ \t]*<extracted-values>[\s\S]*?</extracted-values>\s*")?;
    Ok(re.replace_all(output, ""))
}

fn parse_memory_section_xml(content: &str) -> Result<MemorySections, regex::Error> {
    let mut sections = MemorySections::default();

    let observations_re = Regex::new(
        r"(?im)^[ \t]*<observations>(?:([^\r\n]*?)</observations>[ \t]*$|([\s\S]*?)^[ \t]*</observations>)",
    )?;
    let blocks: Vec<String> = observations_re
        .captures_iter(content)
        .map(|c| {
            c.get(1)
                .or(c.get(2))
                .map(|m| m.as_str().trim().to_owned())
                .unwrap_or_default()
        })
        .filter(|s| !s.is_empty())
        .collect();
    sections.observations = if observations_re.is_match(content) {
        blocks.join("\n")
    } else {
        extract_list_items_only(content)?
    };

    sections.current_task = first_section(
        content,
        r"(?im)^[ \t]*<current-task>(?:([^\r\n]*?)</current-task>[ \t]*$|([\s\S]*?)^[ \t]*</current-task>)",
    )?;
    sections.suggested_response = first_section(
        content,
        r"(?im)^[ \t]*<suggested-response>(?:([^\r\n]*?)</suggested-response>[ \t]*$|([\s\S]*?)^[ \t]*</suggested-response>)",
    )?;
    sections.thread_title = Regex::new(r"(?im)^[ \t]*<thread-title>([\s\S]*?)</thread-title>")?
        .captures(content)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_owned())
        .unwrap_or_default();
    Ok(sections)
}

fn first_section(content: &str, pattern: &str) -> Result<String, regex::Error> {
    Ok(Regex::new(pattern)?
        .captures(content)
        .and_then(|c| c.get(1).or(c.get(2)))
        .map(|m| m.as_str().trim().to_owned())
        .unwrap_or_default())
}

fn extract_list_items_only(content: &str) -> Result<String, regex::Error> {
    let item = Regex::new(r"^\s*(?:[-*]\s|[0-9]+\.\s)")?;
    let lines: Vec<&str> = content
        .split('\n')
        .filter(|line| item.is_match(line))
        .collect();
    Ok(lines.join("\n").trim().to_owned())
}

fn sanitize_observation_lines(observations: &str) -> String {
    if !observations
        .split('\n')
        .any(|line| utf16_len(line) > MAX_OBSERVATION_LINE_UNITS)
    {
        return observations.to_owned();
    }
    observations
        .split('\n')
        .map(|line| {
            if utf16_len(line) > MAX_OBSERVATION_LINE_UNITS {
                format!(
                    "{}{TRUNCATION_MARK}",
                    prefix_within_units(line, MAX_OBSERVATION_LINE_UNITS)
                )
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn prefix_within_units(s: &str, units: usize) -> &str {
    let mut used = 0;
    for (idx, ch) in s.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &s[..idx];
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_node_golden_vectors() -> Result<(), String> {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/turn/fixtures/om_observer_parse.json"
        ))
        .map_err(|e| e.to_string())?;
        let cases = cases.as_array().ok_or("fixture is not an array")?;
        for case in cases {
            let input = case["input"].as_str().ok_or("missing input")?;
            let expected = &case["expected"];
            let got = parse_observer_output(input).map_err(|e| e.to_string())?;
            let want_observations = expected["observations"].as_str().unwrap_or("");
            if got.observations != want_observations
                || got.current_task.as_deref() != expected["currentTask"].as_str()
                || got.suggested_continuation.as_deref()
                    != expected["suggestedContinuation"].as_str()
                || got.thread_title.as_deref() != expected["threadTitle"].as_str()
            {
                return Err(format!("input {input:?}: got {got:?}, node {expected}"));
            }
        }
        Ok(())
    }

    #[test]
    fn long_line_is_cut_to_whole_characters_within_budget() {
        let long = format!("{}\u{1F600}", "a".repeat(MAX_OBSERVATION_LINE_UNITS - 1));
        let out = sanitize_observation_lines(&long);
        assert_eq!(
            out,
            format!(
                "{}{TRUNCATION_MARK}",
                "a".repeat(MAX_OBSERVATION_LINE_UNITS - 1)
            )
        );
    }
}
