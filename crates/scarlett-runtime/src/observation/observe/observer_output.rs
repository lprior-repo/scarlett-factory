use super::degenerate::detect_degenerate_repetition;
use super::js_text::{is_js_space, js_trim};
use super::observation_lines::{sanitize_observation_lines, sort_observations_by_time};
use super::prompt::{PromptExtractor, UNCHANGED_EXTRACTOR_VALUE};
use super::section::{
    extract_list_items_only, first_tag_body, line_start_body, remove_first_tag_block,
    section_bodies, strip_tag_blocks, tag_bodies,
};
use super::thread_title::parse_thread_title;
use serde_json::{Map, Value};

const EXTRACTED_VALUES_TAG: &str = "extracted-values";
const EXTRACTED_VALUES_PLACEHOLDER: &str = "Write only the extracted values JSON object here.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionFailure {
    pub slug: String,
    pub error: String,
}

pub type ExtractedValues = Vec<(String, String)>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedObserverOutput {
    pub observations: String,
    pub current_task: Option<String>,
    pub suggested_continuation: Option<String>,
    pub thread_title: Option<String>,
    pub extracted_values: ExtractedValues,
    pub extraction_failures: Vec<ExtractionFailure>,
    pub degenerate: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MultiThreadObserverOutput {
    pub threads: Vec<(String, ParsedObserverOutput)>,
    pub degenerate: bool,
}

fn is_unchanged_lead(ch: char) -> bool {
    is_js_space(ch) || matches!(ch, '`' | '\'' | '"' | '*')
}

fn is_unchanged_tail(ch: char) -> bool {
    is_unchanged_lead(ch) || matches!(ch, '.' | '!')
}

fn is_unchanged(value: &str) -> bool {
    let rest = value.trim_start_matches(is_unchanged_lead);
    let Some(head) = rest.get(..UNCHANGED_EXTRACTOR_VALUE.len()) else {
        return false;
    };
    head.eq_ignore_ascii_case(UNCHANGED_EXTRACTOR_VALUE)
        && match rest.get(head.len()..) {
            Some(tail) => tail.chars().all(is_unchanged_tail),
            None => false,
        }
}

fn tag_string_value(trimmed: &str) -> String {
    if trimmed.starts_with('"')
        && let Ok(decoded) = serde_json::from_str::<String>(trimmed)
    {
        return decoded;
    }
    trimmed.to_owned()
}

fn zod_string_error(value: &Value) -> String {
    let received = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    format!(
        "[\n  {{\n    \"expected\": \"string\",\n    \"code\": \"invalid_type\",\n    \"path\": [],\n    \"message\": \"Invalid input: expected string, received {received}\"\n  }}\n]"
    )
}

fn set_value(values: &mut ExtractedValues, slug: &str, value: String) {
    match values.iter_mut().find(|(key, _)| key == slug) {
        Some(entry) => entry.1 = value,
        None => values.push((slug.to_owned(), value)),
    }
}

fn extracted_string(values: &ExtractedValues, slug: &str) -> Option<String> {
    values
        .iter()
        .find(|(key, _)| key == slug)
        .map(|(_, value)| js_trim(value))
        .filter(|trimmed| !trimmed.is_empty())
        .map(str::to_owned)
}

fn trimmed_non_empty(text: &str) -> Option<String> {
    let trimmed = js_trim(text);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn parse_extracted_values_object(raw: &str) -> Result<Option<Map<String, Value>>, String> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() || trimmed.starts_with(EXTRACTED_VALUES_PLACEHOLDER) {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(object)) => Ok(Some(object)),
        Ok(_) => Err(format!(
            "{EXTRACTED_VALUES_TAG} must contain a JSON object."
        )),
        Err(error) => Err(error.to_string()),
    }
}

fn collect_json_values<'a>(
    output: &str,
    inline: &[&PromptExtractor<'a>],
    values: &mut ExtractedValues,
    failures: &mut Vec<ExtractionFailure>,
    unchanged: &mut Vec<&'a str>,
) {
    for body in tag_bodies(output, EXTRACTED_VALUES_TAG) {
        let object = match parse_extracted_values_object(body) {
            Ok(Some(object)) => object,
            Ok(None) => continue,
            Err(error) => {
                failures.push(ExtractionFailure {
                    slug: EXTRACTED_VALUES_TAG.to_owned(),
                    error,
                });
                continue;
            }
        };
        for extractor in inline {
            let Some(raw) = object.get(extractor.slug) else {
                continue;
            };
            match raw {
                Value::Null => {}
                Value::String(text) if text.is_empty() => {}
                Value::String(text) if extractor.required && is_unchanged(text) => {
                    if !unchanged.contains(&extractor.slug) {
                        unchanged.push(extractor.slug);
                    }
                }
                Value::String(text) => set_value(values, extractor.slug, text.clone()),
                other => failures.push(ExtractionFailure {
                    slug: extractor.slug.to_owned(),
                    error: zod_string_error(other),
                }),
            }
        }
    }
}

fn collect_tag_values(
    output: &str,
    inline: &[&PromptExtractor<'_>],
    values: &mut ExtractedValues,
    failures: &mut Vec<ExtractionFailure>,
    unchanged: &[&str],
) {
    for extractor in inline {
        if values.iter().any(|(slug, _)| slug == extractor.slug)
            || unchanged.contains(&extractor.slug)
        {
            continue;
        }
        let raw = tag_bodies(output, extractor.slug)
            .last()
            .map(|body| js_trim(body))
            .filter(|trimmed| !trimmed.is_empty());
        let Some(raw) = raw else {
            if extractor.required {
                failures.push(ExtractionFailure {
                    slug: extractor.slug.to_owned(),
                    error: format!(
                        "Observer output did not include the required <{}> section",
                        extractor.slug
                    ),
                });
            }
            continue;
        };
        if extractor.required && is_unchanged(raw) {
            continue;
        }
        set_value(values, extractor.slug, tag_string_value(raw));
    }
}

pub fn parse_extracted_values(
    output: &str,
    extractors: &[PromptExtractor<'_>],
) -> (ExtractedValues, Vec<ExtractionFailure>) {
    let inline: Vec<&PromptExtractor<'_>> = extractors.iter().filter(|e| e.inline).collect();
    let mut values = ExtractedValues::new();
    let mut failures = Vec::new();
    let mut unchanged: Vec<&str> = Vec::new();
    collect_json_values(output, &inline, &mut values, &mut failures, &mut unchanged);
    collect_tag_values(output, &inline, &mut values, &mut failures, &unchanged);
    (values, failures)
}

pub fn strip_extractor_sections(output: &str, extractors: &[PromptExtractor<'_>]) -> String {
    let mut stripped = strip_tag_blocks(output, EXTRACTED_VALUES_TAG);
    for extractor in extractors.iter().filter(|e| e.inline) {
        stripped = strip_tag_blocks(&stripped, extractor.slug);
    }
    stripped
}

struct MemorySections {
    observations: String,
    current_task: Option<String>,
    suggested_response: Option<String>,
    thread_title: Option<String>,
}

fn parse_memory_section_xml(content: &str) -> MemorySections {
    let bodies = section_bodies(content, "observations", true);
    let observations = if bodies.is_empty() {
        extract_list_items_only(content)
    } else {
        bodies
            .iter()
            .map(|body| js_trim(body))
            .filter(|body| !body.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    MemorySections {
        observations,
        current_task: section_bodies(content, "current-task", false)
            .first()
            .and_then(|body| trimmed_non_empty(body)),
        suggested_response: section_bodies(content, "suggested-response", false)
            .first()
            .and_then(|body| trimmed_non_empty(body)),
        thread_title: parse_thread_title(content).map(str::to_owned),
    }
}

pub fn parse_observer_output(
    output: &str,
    extractors: &[PromptExtractor<'_>],
) -> ParsedObserverOutput {
    if detect_degenerate_repetition(&sanitize_observation_lines(output)) {
        return ParsedObserverOutput {
            degenerate: true,
            ..ParsedObserverOutput::default()
        };
    }
    let (values, extraction_failures) = parse_extracted_values(output, extractors);
    let stripped = strip_extractor_sections(output, extractors);
    let parsed = parse_memory_section_xml(&stripped);
    ParsedObserverOutput {
        observations: sort_observations_by_time(&sanitize_observation_lines(&parsed.observations)),
        current_task: parsed
            .current_task
            .or_else(|| extracted_string(&values, "current-task")),
        suggested_continuation: parsed
            .suggested_response
            .or_else(|| extracted_string(&values, "suggested-response")),
        thread_title: parsed
            .thread_title
            .or_else(|| extracted_string(&values, "thread-title")),
        extracted_values: values,
        extraction_failures,
        degenerate: false,
    }
}

fn thread_blocks(content: &str) -> Vec<(&str, &str)> {
    const OPEN: &str = "<thread";
    let lower = content.to_ascii_lowercase();
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    for _ in 0..=lower.len() {
        let rest = match lower.get(cursor..) {
            Some(rest) => rest,
            None => break,
        };
        let offset = match rest.find(OPEN) {
            Some(offset) => offset,
            None => break,
        };
        let start = cursor + offset;
        match thread_block_at(content, &lower, start + OPEN.len()) {
            Some((id, body, end)) => {
                blocks.push((id, body));
                cursor = end;
            }
            None => cursor = start + 1,
        }
    }
    blocks
}

fn thread_block_at<'a>(
    content: &'a str,
    lower: &str,
    after_open: usize,
) -> Option<(&'a str, &'a str, usize)> {
    let rest = content.get(after_open..)?;
    let after_space = rest.trim_start_matches(is_js_space);
    if after_space.len() == rest.len() {
        return None;
    }
    let id_start = content.len() - after_space.len();
    if !lower.get(id_start..)?.starts_with("id=\"") {
        return None;
    }
    let id_text = id_start + "id=\"".len();
    let id_len = content.get(id_text..)?.find('"')?;
    if id_len == 0 {
        return None;
    }
    let id = content.get(id_text..id_text + id_len)?;
    let gt = id_text + id_len + 1;
    if content.as_bytes().get(gt) != Some(&b'>') {
        return None;
    }
    let body_start = gt + 1;
    let close = lower.get(body_start..)?.find("</thread>")?;
    let body = content.get(body_start..body_start + close)?;
    Some((id, body, body_start + close + "</thread>".len()))
}

fn take_section(observations: &mut String, thread_content: &str, tag: &str) -> Option<String> {
    let body = first_tag_body(thread_content, tag).filter(|body| !body.is_empty())?;
    *observations = remove_first_tag_block(observations, tag);
    trimmed_non_empty(body)
}

fn insert_thread(
    threads: &mut Vec<(String, ParsedObserverOutput)>,
    id: &str,
    parsed: ParsedObserverOutput,
) {
    match threads.iter_mut().find(|(key, _)| key == id) {
        Some(entry) => entry.1 = parsed,
        None => threads.push((id.to_owned(), parsed)),
    }
}

pub fn parse_multi_thread_observer_output(
    output: &str,
    extractors: &[PromptExtractor<'_>],
) -> MultiThreadObserverOutput {
    if detect_degenerate_repetition(&sanitize_observation_lines(output)) {
        return MultiThreadObserverOutput {
            threads: Vec::new(),
            degenerate: true,
        };
    }
    let observations_content = match line_start_body(output, "observations") {
        Some(body) => body,
        None => output,
    };
    let mut threads = Vec::new();
    for (thread_id, thread_content) in thread_blocks(observations_content) {
        if thread_content.is_empty() {
            continue;
        }
        let (values, extraction_failures) = parse_extracted_values(thread_content, extractors);
        let mut observations = strip_extractor_sections(thread_content, extractors);
        let current_task = take_section(&mut observations, thread_content, "current-task");
        let suggested_continuation =
            take_section(&mut observations, thread_content, "suggested-response");
        let thread_title = take_section(&mut observations, thread_content, "thread-title");
        let observations =
            sort_observations_by_time(&sanitize_observation_lines(js_trim(&observations)));
        let parsed = ParsedObserverOutput {
            observations,
            current_task: current_task.or_else(|| extracted_string(&values, "current-task")),
            suggested_continuation: suggested_continuation
                .or_else(|| extracted_string(&values, "suggested-response")),
            thread_title: thread_title.or_else(|| extracted_string(&values, "thread-title")),
            extracted_values: values,
            extraction_failures,
            degenerate: false,
        };
        insert_thread(&mut threads, thread_id, parsed);
    }
    MultiThreadObserverOutput {
        threads,
        degenerate: false,
    }
}
