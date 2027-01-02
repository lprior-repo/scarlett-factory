use std::collections::BTreeSet;

use dioxus::prelude::*;

use super::client::Api;
use super::common::{Notice, action_message};
use super::model::{ActionResult, Answer, Page, Question};

#[component]
pub fn Questions(
    project: String,
    api: Api,
    run_id: String,
    questions: Page<Question>,
    on_answered: EventHandler<ActionResult>,
) -> Element {
    rsx! {
        section { class: "runs-questions", aria_label: "Interview questions",
            if questions.data.is_empty() {
                p { "Waiting for the first question…" }
            } else {
                p { role: "status", "Awaiting input" }
                if questions.data.len() > 1 {
                    p { "{questions.data.len().saturating_sub(1)} more pending" }
                }
                for question in questions.data.iter().cloned() {
                    QuestionForm { key: "{question.id}", project: project.clone(), api: api.clone(), run_id: run_id.clone(), question, on_answered }
                }
            }
        }
    }
}

#[component]
pub fn QuestionForm(
    project: String,
    api: Api,
    run_id: String,
    question: Question,
    on_answered: EventHandler<ActionResult>,
) -> Element {
    let mut selected = use_signal(BTreeSet::new);
    let mut text = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let stacked = question
        .options
        .iter()
        .any(|option| option.label.chars().count() > 40);
    let question_for_submit = question.clone();
    let submit = use_callback(move |answer: Answer| {
        if busy() {
            return;
        }
        if let Err(message) = validate_answer(&question_for_submit, &answer) {
            error.set(Some(message.to_owned()));
            return;
        }
        busy.set(true);
        error.set(None);
        let api = api.clone();
        let project = project.clone();
        let run_id = run_id.clone();
        let question_id = question_for_submit.id.clone();
        spawn(async move {
            let result = api.answer(&project, &run_id, &question_id, &answer).await;
            busy.set(false);
            match result {
                Ok(()) => on_answered.call(ActionResult::success("answer", "Answer submitted.")),
                Err(failure) => error.set(Some(action_message(&failure, "answer"))),
            }
        });
    });
    rsx! {
        article { class: "runs-question", aria_label: "Interview question",
            h2 { "{question.text}" }
            p { class: "runs-question-stage", "Stage: {question.stage}" }
            if let Some(context) = &question.context_display {
                details {
                    summary { "Context from preceding stage" }
                    pre { "{context}" }
                }
            }
            div { class: if stacked { "runs-options runs-options-stacked" } else { "runs-options" },
                match question.question_type.as_str() {
                    "yes_no" => rsx! {
                        button { r#type: "button", aria_label: "Answer no", disabled: busy(), onclick: move |_| submit(Answer::No), "No" }
                        button { r#type: "button", aria_label: "Answer yes", disabled: busy(), onclick: move |_| submit(Answer::Yes), "Yes" }
                    },
                    "confirmation" => rsx! {
                        button { r#type: "button", disabled: busy(), onclick: move |_| submit(Answer::Yes), "Confirm" }
                    },
                    "multiple_choice" => rsx! {
                        for option in question.options.iter().cloned() {
                            button {
                                key: "{option.key}",
                                r#type: "button",
                                disabled: busy(),
                                onclick: move |_| submit(Answer::Selected { option_key: option.key.clone() }),
                                strong { "{option.label}" }
                                if let Some(description) = &option.description { span { "{description}" } }
                                if let Some(preview) = &option.preview { pre { "{preview}" } }
                            }
                        }
                    },
                    "multi_select" => rsx! {
                        for option in question.options.iter().cloned() {
                            label { key: "{option.key}", class: "runs-option",
                                input {
                                    r#type: "checkbox",
                                    checked: selected().contains(&option.key),
                                    disabled: busy(),
                                    onchange: move |event| {
                                        if event.checked() { selected.write().insert(option.key.clone()); } else { selected.write().remove(&option.key); }
                                    },
                                }
                                span { "{option.label}" }
                                if let Some(description) = &option.description { small { "{description}" } }
                                if let Some(preview) = &option.preview { pre { "{preview}" } }
                            }
                        }
                        p { "{selected().len()} selected" }
                        button { r#type: "button", disabled: busy() || selected().is_empty(), onclick: move |_| submit(Answer::MultiSelected { option_keys: selected.read().iter().cloned().collect() }),
                            if question.allow_freeform { "Submit selection" } else { "Submit" }
                        }
                    },
                    _ => rsx! {},
                }
            }
            if question.question_type == "freeform" || question.allow_freeform {
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        let answer = text().trim().to_owned();
                        if answer.is_empty() {
                            error.set(Some("Answer can't be blank.".to_owned()));
                            return;
                        }
                        submit(Answer::Text { text: answer });
                    },
                    label { r#for: "runs-answer-{question.id}", "Your answer" }
                    textarea { id: "runs-answer-{question.id}", aria_label: "Your answer", placeholder: "Answer in your own words", disabled: busy(), value: "{text}", oninput: move |event| text.set(event.value()) }
                    button { r#type: "submit", disabled: busy(), if busy() { "Sending…" } else { "Send" } }
                }
            }
            if let Some(message) = error() {
                Notice { message, tone: "error" }
            }
        }
    }
}

pub fn validate_answer(question: &Question, answer: &Answer) -> Result<(), &'static str> {
    match answer {
        Answer::Yes | Answer::No
            if matches!(question.question_type.as_str(), "yes_no" | "confirmation") =>
        {
            Ok(())
        }
        Answer::Selected { option_key }
            if question.question_type == "multiple_choice"
                && question
                    .options
                    .iter()
                    .any(|option| &option.key == option_key) =>
        {
            Ok(())
        }
        Answer::MultiSelected { option_keys }
            if question.question_type == "multi_select"
                && !option_keys.is_empty()
                && option_keys
                    .iter()
                    .all(|key| question.options.iter().any(|option| &option.key == key)) =>
        {
            Ok(())
        }
        Answer::Text { text }
            if (question.question_type == "freeform" || question.allow_freeform)
                && !text.trim().is_empty() =>
        {
            Ok(())
        }
        _ => Err("This answer does not match the question's available choices."),
    }
}
