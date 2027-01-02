use super::observation_groups::strip_observation_groups;
use super::prompts;
use crate::memory::js;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractorSet {
    Unconfigured,
    Empty,
}

const CURRENT_TASK_SENTENCE: &str = " If the user asks a question or gives a new task, make it clear in <current-task> that this is the priority.";
const SUGGESTED_RESPONSE_SENTENCE: &str = " If the assistant needs to respond to the user, indicate in <suggested-response> that it should pause for user reply before continuing other tasks.";
const CUSTOM_INSTRUCTIONS_HEADER: &str = "\n\n=== CUSTOM INSTRUCTIONS ===\n\n";

pub fn build_reflector_system_prompt(
    instruction: Option<&str>,
    extractors: ExtractorSet,
) -> String {
    let (format, current_task, suggested_response) = match extractors {
        ExtractorSet::Unconfigured => (
            prompts::OBSERVER_OUTPUT_FORMAT_LIVE,
            CURRENT_TASK_SENTENCE,
            SUGGESTED_RESPONSE_SENTENCE,
        ),
        ExtractorSet::Empty => (prompts::OBSERVER_OUTPUT_FORMAT, "", ""),
    };
    let mut prompt = String::new();
    prompt.push_str(prompts::REFLECTOR_SYSTEM_HEAD);
    prompt.push_str(format);
    prompt.push_str(prompts::REFLECTOR_SYSTEM_MIDDLE);
    prompt.push_str(format);
    prompt.push_str("\n\nUser messages are extremely important.");
    prompt.push_str(current_task);
    prompt.push_str(suggested_response);
    if let Some(text) = instruction.filter(|text| !text.is_empty()) {
        prompt.push_str(CUSTOM_INSTRUCTIONS_HEADER);
        prompt.push_str(text);
    }
    prompt
}

pub fn compression_guidance(level: u8) -> &'static str {
    match level {
        1 => prompts::COMPRESSION_GUIDANCE_1,
        2 => prompts::COMPRESSION_GUIDANCE_2,
        3 => prompts::COMPRESSION_GUIDANCE_3,
        4 => prompts::COMPRESSION_GUIDANCE_4,
        _ => "",
    }
}

pub fn build_reflector_prompt(
    observations: &str,
    manual_prompt: Option<&str>,
    level: u8,
    skip_continuation_hints: bool,
) -> String {
    let mut prompt = format!(
        "## OBSERVATIONS TO REFLECT ON\n\n{}\n\n---\n\nPlease analyze these observations and produce a refined, condensed version that will become the assistant's entire memory going forward.",
        strip_observation_groups(observations)
    );
    if let Some(manual) = manual_prompt.filter(|manual| !manual.is_empty()) {
        prompt.push_str("\n\n## SPECIFIC GUIDANCE\n\n");
        prompt.push_str(manual);
    }
    let guidance = compression_guidance(level);
    if !guidance.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(guidance);
    }
    if skip_continuation_hints {
        prompt.push_str("\n\nOutput <observations> every time.");
    }
    prompt
}

pub fn validate_compression(reflected_tokens: f64, target_threshold: f64) -> bool {
    reflected_tokens < target_threshold
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReflectorSections {
    pub observations: String,
    pub current_task: String,
    pub suggested_response: String,
}

pub fn parse_reflector_section_xml(content: &str) -> ReflectorSections {
    let blocks = observation_blocks(content);
    let observations = if blocks.is_empty() {
        let items = extract_list_items(content);
        if items.is_empty() {
            js::trim(content).to_owned()
        } else {
            items
        }
    } else {
        blocks
            .iter()
            .map(|block| js::trim(block))
            .filter(|block| !block.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    ReflectorSections {
        observations,
        current_task: tag_content_ci(content, "<current-task>", "</current-task>")
            .map_or_else(String::new, |text| js::trim(text).to_owned()),
        suggested_response: tag_content_ci(
            content,
            "<suggested-response>",
            "</suggested-response>",
        )
        .map_or_else(String::new, |text| js::trim(text).to_owned()),
    }
}

pub(crate) fn line_starts(content: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(content.char_indices().filter_map(|(index, ch)| {
        matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}').then_some(index + ch.len_utf8())
    }))
}

fn match_tag_at_line(content: &str, line_start: usize, tag: &str) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut index = line_start;
    while let Some(b' ' | b'\t') = bytes.get(index) {
        index += 1;
    }
    let end = index + tag.len();
    bytes
        .get(index..end)?
        .eq_ignore_ascii_case(tag.as_bytes())
        .then_some(end)
}

fn observation_blocks(content: &str) -> Vec<&str> {
    const OPEN: &str = "<observations>";
    const CLOSE: &str = "</observations>";
    let mut blocks = Vec::new();
    let mut resume_at = 0;
    for line_start in line_starts(content) {
        if line_start < resume_at {
            continue;
        }
        let Some(open_end) = match_tag_at_line(content, line_start, OPEN) else {
            continue;
        };
        let closing = line_starts(content)
            .filter(|&line| line >= open_end)
            .find_map(|line| {
                match_tag_at_line(content, line, CLOSE).map(|close_end| (line, close_end))
            });
        let Some((close_line, close_end)) = closing else {
            break;
        };
        let block = match content.get(open_end..close_line) {
            Some(block) => block,
            None => "",
        };
        blocks.push(block);
        resume_at = close_end;
    }
    blocks
}

pub(crate) fn find_ascii_ci(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    haystack
        .as_bytes()
        .get(from..)?
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
        .map(|index| index + from)
}

fn tag_content_ci<'a>(content: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = find_ascii_ci(content, open, 0)? + open.len();
    let end = find_ascii_ci(content, close, start)?;
    content.get(start..end)
}

fn is_list_item(line: &str) -> bool {
    let rest = line.trim_start_matches(js::is_js_space);
    if let Some(after) = rest.strip_prefix(['-', '*']) {
        return after.chars().next().is_some_and(js::is_js_space);
    }
    let digits = rest.trim_start_matches(|ch: char| ch.is_ascii_digit());
    digits.len() < rest.len()
        && digits
            .strip_prefix('.')
            .and_then(|after| after.chars().next())
            .is_some_and(js::is_js_space)
}

fn extract_list_items(content: &str) -> String {
    let items: Vec<&str> = content
        .split('\n')
        .filter(|line| is_list_item(line))
        .collect();
    js::trim(&items.join("\n")).to_owned()
}
