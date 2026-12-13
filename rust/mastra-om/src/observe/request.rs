use super::observer_format::{ObserverLine, ObserverLineContext, format_observer_lines};
use super::prompt::{PromptExtractor, build_observer_system_prompt};

const HISTORY_HEADER: &str = "## New Message History to Observe\n\n";
const HISTORY_FOOTER: &str = "\n\n---\n\n## Your Task\n\nExtract new observations from the message history above. Do not repeat observations that are already in the previous observations. Add your new observations in the format specified in your instructions.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverTextRequest {
    pub system: String,
    pub user_content: Vec<String>,
}

pub fn build_observer_text_request(
    instruction: Option<&str>,
    extractors: &[PromptExtractor<'_>],
    messages: &[&[ObserverLine<'_>]],
    previous_observations: Option<&str>,
) -> ObserverTextRequest {
    let mut context = ObserverLineContext::default();
    let system = build_observer_system_prompt(false, instruction, true, Some(extractors));
    let mut user_content = Vec::with_capacity(messages.len() + 3);
    if let Some(previous) = previous_observations.filter(|text| !text.is_empty()) {
        user_content.push(format!(
            "## Previous Observations\n\n{previous}\n\n---\n\nDo not repeat these existing observations. Your new observations will be appended to the existing observations.\n\n"
        ));
    }
    user_content.push(HISTORY_HEADER.to_owned());
    for lines in messages {
        let (text, next_context) = format_observer_lines(lines, &context);
        if !text.is_empty() {
            user_content.push(text);
        }
        context = next_context;
    }
    user_content.push(HISTORY_FOOTER.to_owned());
    ObserverTextRequest {
        system,
        user_content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prior_memory_precedes_history_and_each_message_keeps_its_own_block() {
        let line = ObserverLine {
            date: Some("Dec 13 2026"),
            time: Some("3:19 PM"),
            title: "User",
            body: "hello",
            always_show_time: false,
        };
        let lines = std::slice::from_ref(&line);
        let request =
            build_observer_text_request(None, &[], &[lines, &[], lines], Some("Prior note"));
        assert_eq!(
            request.user_content,
            [
                "## Previous Observations\n\nPrior note\n\n---\n\nDo not repeat these existing observations. Your new observations will be appended to the existing observations.\n\n",
                HISTORY_HEADER,
                "Dec 13 2026:\nUser (3:19 PM): hello",
                "User: hello",
                HISTORY_FOOTER
            ]
        );
    }
}
