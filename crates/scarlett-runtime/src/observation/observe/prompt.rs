use super::prompt_consts::{
    CURRENT_TASK_INSTRUCTIONS, OBSERVER_EXTRACTION_INSTRUCTIONS, OBSERVER_GUIDELINES,
    SUGGESTED_RESPONSE_INSTRUCTIONS, THREAD_TITLE_INSTRUCTIONS,
};

pub const UNCHANGED_EXTRACTOR_VALUE: &str = "UNCHANGED";

#[derive(Debug, Clone, Copy)]
pub struct PromptExtractor<'a> {
    pub slug: &'a str,
    pub inline: bool,
    pub instructions: &'a str,
    pub required: bool,
}

pub fn built_in_extractors() -> [PromptExtractor<'static>; 3] {
    [
        PromptExtractor {
            slug: "current-task",
            inline: true,
            instructions: CURRENT_TASK_INSTRUCTIONS,
            required: false,
        },
        PromptExtractor {
            slug: "suggested-response",
            inline: true,
            instructions: SUGGESTED_RESPONSE_INSTRUCTIONS,
            required: false,
        },
        PromptExtractor {
            slug: "thread-title",
            inline: true,
            instructions: THREAD_TITLE_INSTRUCTIONS,
            required: false,
        },
    ]
}

fn build_extractor_output_sections(extractors: &[PromptExtractor<'_>]) -> String {
    let mut inline = extractors.iter().filter(|e| e.inline).peekable();
    if inline.peek().is_none() {
        return String::new();
    }
    let sections = inline
        .map(|e| {
            let requirement = if e.required {
                format!(
                    "This section is REQUIRED: always output <{slug}>. If nothing needs to change, write exactly {UNCHANGED_EXTRACTOR_VALUE} inside the tag.",
                    slug = e.slug,
                )
            } else {
                format!(
                    "Include this section when the observations contain relevant information for <{slug}>. Write only that information inside the tag.",
                    slug = e.slug,
                )
            };
            format!(
                "<{slug}>\n{instructions}\n{requirement}\n</{slug}>",
                slug = e.slug,
                instructions = e.instructions,
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let header = if extractors.iter().any(|e| e.inline && e.required) {
        "Additional XML sections:\nOutput these tags after <observations>, following the instructions in each tag."
    } else {
        "Additional optional XML sections:\nIf the observations include information relevant to any of these tags, output that tag after <observations> and include the relevant information."
    };
    format!("{header}\n{sections}")
}

fn build_observer_output_format(extractors: Option<&[PromptExtractor<'_>]>) -> String {
    let use_defaults = extractors.is_none();
    let extractors = match extractors {
        Some(extractors) => extractors,
        None => &[],
    };
    let sections = build_extractor_output_sections(extractors);
    let tail = if !sections.is_empty() {
        sections
    } else if use_defaults {
        DEFAULT_SECTIONS.to_owned()
    } else {
        String::new()
    };
    let mut out = String::from(OUTPUT_FORMAT_HEAD);
    out.push_str(&tail);
    out
}

const OUTPUT_FORMAT_HEAD: &str = r#"Use priority levels:
- 🔴 High: explicit user facts, preferences, unresolved goals, critical context
- 🟡 Medium: project details, learned information, tool results
- 🟢 Low: minor details, uncertain observations
- ✅ Completed: concrete task finished, question answered, issue resolved, goal achieved, or subtask completed in a way that helps the assistant know it is done

Group related observations (like tool sequences) by indenting:
* 🔴 (14:33) Agent debugging auth issue
  * -> ran git status, found 3 modified files
  * -> viewed auth.ts:45-60, found missing null check
  * -> applied fix, tests now pass
  * ✅ Tests passing, auth issue resolved

Group observations by date. Within a date, list observations in the order the events happened (not by importance), each with 24-hour time.

<observations>
Date: Dec 4, 2025
* 🔴 (14:30) User prefers direct answers
* 🔴 (14:31) Working on feature X
* 🟡 (14:32) User might prefer dark mode

Date: Dec 5, 2025
* 🔴 (09:15) Continued work on feature X
</observations>

"#;

const DEFAULT_SECTIONS: &str = r#"
<current-task>
State the current task(s) explicitly:
- Primary: What the agent is currently working on
- Secondary: Other pending tasks (mark as "waiting for user" if appropriate)
</current-task>

<suggested-response>
Hint for the agent's immediate next message. Examples:
- "I've updated the navigation model. Let me walk you through the changes..."
- "The assistant should wait for the user to respond before continuing."
- Call the view tool on src/example.ts to continue debugging.
</suggested-response>"#;

const OPENING: &str = "You are the memory consciousness of an AI assistant. Your observations will be the ONLY information the assistant has about past interactions with this user.\n\nExtract observations that will help the assistant remember:\n\n";

#[derive(Clone, Copy)]
struct PromptFlags {
    current_task: bool,
    suggested_response: bool,
    include_thread_title: bool,
}

fn prompt_flags(
    extractors: Option<&[PromptExtractor<'_>]>,
    include_thread_title: bool,
) -> PromptFlags {
    let active = |slug: &str| extractors.is_none_or(|list| list.iter().any(|e| e.slug == slug));
    PromptFlags {
        current_task: active("current-task"),
        suggested_response: active("suggested-response"),
        include_thread_title,
    }
}

fn push_current_task_example(out: &mut String, flags: PromptFlags, first: bool) {
    if flags.current_task {
        let text = if first {
            "What the agent is currently working on in this thread"
        } else {
            "Current task for this thread"
        };
        out.push_str(&format!("\n\n<current-task>\n{text}\n</current-task>"));
    }
}

fn push_suggested_response_example(out: &mut String, flags: PromptFlags, first: bool) {
    if flags.suggested_response {
        let text = if first {
            "Hint for the agent's next message in this thread"
        } else {
            "Suggested response for this thread"
        };
        out.push_str(&format!(
            "\n\n<suggested-response>\n{text}\n</suggested-response>"
        ));
    }
}

fn push_thread_title_example(out: &mut String, flags: PromptFlags, first: bool) {
    if flags.include_thread_title {
        let title = if first {
            "Feature X implementation"
        } else {
            "Deployment setup"
        };
        out.push_str(&format!("\n<thread-title>{title}</thread-title>"));
    }
}

fn build_multi_thread_prompt(
    out: &mut String,
    output_format: &str,
    flags: PromptFlags,
    current_task_note: &str,
    custom: &str,
) {
    let mut sections = vec!["observations"];
    if flags.current_task {
        sections.push("current-task");
    }
    if flags.suggested_response {
        sections.push("suggested-response");
    }
    if flags.include_thread_title {
        sections.push("thread-title");
    }
    out.push_str("\n\n=== MULTI-THREAD INPUT ===\n\n");
    out.push_str("You will receive messages from MULTIPLE conversation threads, each wrapped in <thread id=\"...\"> tags.\n");
    out.push_str("Process each thread separately and output observations for each thread.\n\n");
    out.push_str(
        "=== OUTPUT FORMAT ===\n\nYour output MUST use XML tags to structure the response.",
    );
    out.push_str(&format!(
        " Each thread's {} should be nested inside a <thread id=\"...\"> block within <observations>.",
        join_sections(&sections),
    ));
    out.push_str("\n\nUse this observation format inside each thread block:\n\n");
    out.push_str(output_format);
    out.push_str("\n\nFor multi-thread output, wrap each thread's observations like this:\n\n");
    out.push_str("<observations>\n<thread id=\"thread_id_1\">\nDate: Dec 4, 2025\n* 🔴 (14:30) User prefers direct answers\n* 🔴 (14:31) Working on feature X");
    push_current_task_example(out, flags, true);
    push_suggested_response_example(out, flags, true);
    push_thread_title_example(out, flags, true);
    out.push_str("\n</thread>\n\n<thread id=\"thread_id_2\">\nDate: Dec 5, 2025\n* 🔴 (09:15) User asked about deployment");
    push_current_task_example(out, flags, false);
    push_suggested_response_example(out, flags, false);
    push_thread_title_example(out, flags, false);
    out.push_str("\n</thread>\n</observations>\n\n=== GUIDELINES ===\n\n");
    out.push_str(OBSERVER_GUIDELINES);
    out.push_str("\n\nRemember: These observations are the assistant's ONLY memory. Make them count.\n\nUser messages are extremely important.");
    out.push_str(current_task_note);
    out.push_str(custom);
}

fn build_single_thread_prompt(
    out: &mut String,
    output_format: &str,
    flags: PromptFlags,
    current_task_note: &str,
    custom: &str,
) {
    out.push_str("\n\n=== OUTPUT FORMAT ===\n\nYour output MUST use XML tags to structure the response. This allows the system to properly parse and manage memory over time.\n\n");
    out.push_str(output_format);
    out.push_str("\n\n=== GUIDELINES ===\n\n");
    out.push_str(OBSERVER_GUIDELINES);
    out.push_str("\n\n=== IMPORTANT: THREAD ATTRIBUTION ===\n\nDo NOT add thread identifiers, thread IDs, or <thread> tags to your observations.\nThread attribution is handled externally by the system.\nSimply output your observations without any thread-related markup.");
    out.push_str("\n\nRemember: These observations are the assistant's ONLY memory. Make them count.\n\nUser messages are extremely important.");
    out.push_str(current_task_note);
    if flags.suggested_response {
        out.push_str(" If the assistant needs to respond to the user, indicate in <suggested-response> that it should pause for user reply before continuing other tasks.");
    }
    out.push_str(custom);
}

pub fn build_observer_system_prompt(
    multi_thread: bool,
    instruction: Option<&str>,
    include_thread_title: bool,
    extractors: Option<&[PromptExtractor<'_>]>,
) -> String {
    let output_format = build_observer_output_format(extractors);
    let custom = match instruction {
        Some(text) if !text.is_empty() => format!("\n\n=== CUSTOM INSTRUCTIONS ===\n\n{text}"),
        _ => String::new(),
    };
    let flags = prompt_flags(extractors, include_thread_title);
    let current_task_note = if flags.current_task {
        " If the user asks a question or gives a new task, make it clear in <current-task> that this is the priority."
    } else {
        ""
    };
    let mut out = String::from(OPENING);
    out.push_str(OBSERVER_EXTRACTION_INSTRUCTIONS);
    if multi_thread {
        build_multi_thread_prompt(&mut out, &output_format, flags, current_task_note, &custom);
    } else {
        build_single_thread_prompt(&mut out, &output_format, flags, current_task_note, &custom);
    }
    out
}

fn join_sections(sections: &[&str]) -> String {
    match sections {
        [only] => (*only).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
        [] => String::new(),
    }
}
