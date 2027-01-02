use dioxus::prelude::*;

use super::super::model::{GithubOwner, GithubStrategyForm, PROVIDERS, State};
use super::super::ui::{
    ExternalLink, Field, HelpDisclosure, INPUT_CLASS, OptionCard, PasswordInput,
    SECONDARY_BUTTON_CLASS,
};
use super::layout::StepPanel;

#[component]
pub fn LlmScreen(
    state: Signal<State>,
    on_submit: EventHandler<()>,
    on_skip: EventHandler<()>,
) -> Element {
    let snapshot = state.read().clone();
    rsx! {
        StepPanel {
            test_id: "install-llm",
            heading: "Add your LLM credentials",
            description: "Each key you enter is validated before it's saved. Skip a provider by leaving it blank, or skip LLM setup entirely and configure providers later.",
            back: Some("/install/sandbox"),
            submitting: snapshot.submitting,
            submitting_label: "Saving...",
            submit_label: "Continue",
            error: snapshot.save_error.clone(),
            on_submit: on_submit,
            secondary: rsx! { button { class: SECONDARY_BUTTON_CLASS, r#type: "button", disabled: snapshot.submitting, onclick: move |_| on_skip.call(()), "Skip LLM setup" } },
            for provider in PROVIDERS {
                div { key: "{provider.id}",
                    Field { label: provider.label,
                        PasswordInput {
                            name: provider.id,
                            id: provider.id,
                            aria_label: provider.label,
                            placeholder: provider.env_var,
                            value: snapshot.provider_keys.get(provider.id).cloned().unwrap_or_default(),
                            on_change: move |value| { state.write().provider_keys.insert(provider.id.into(), value); },
                        }
                    }
                    HelpDisclosure { summary: "Where do I get this?",
                        p { "{provider.help_text}" }
                        ExternalLink { href: provider.help_url, label: provider.help_url }
                    }
                }
            }
        }
    }
}

#[component]
pub fn GithubScreen(state: Signal<State>, on_submit: EventHandler<()>) -> Element {
    let snapshot = state.read().clone();
    let form = snapshot.github.clone();
    let token = form.strategy == GithubStrategyForm::Token;
    rsx! {
        StepPanel {
            test_id: "install-github",
            heading: "Connect GitHub",
            description: "Choose how Scarlett should authenticate. Tokens are stored in the vault; apps hand off to GitHub and return here.",
            back: Some("/install/llm"),
            submitting: snapshot.submitting,
            submitting_label: "Saving...",
            submit_label: if token { "Continue" } else { "Continue on GitHub" },
            error: snapshot.save_error.clone(),
            on_submit: on_submit,
            fieldset { class: "install-fields",
                legend { "Authentication" }
                div { class: "install-cards",
                    OptionCard { title: "Personal access token", body: "Quickest path. Validates a PAT and stores it in the vault.", selected: token,
                        on_select: move |_| state.write().github.strategy = GithubStrategyForm::Token
                    }
                    OptionCard { title: "GitHub App", body: "Recommended for teams. Enables OAuth.", selected: !token,
                        on_select: move |_| state.write().github.strategy = GithubStrategyForm::App
                    }
                }
            }
            if token {
                Field { label: "Personal access token",
                    PasswordInput { name: "github_token", id: "github_token", aria_label: "Personal access token", placeholder: "ghp_...", value: form.token.clone(),
                        on_change: move |value| state.write().github.token = value
                    }
                }
                if !form.username.is_empty() {
                    p { class: "install-note", role: "status", "Previously validated as @{form.username}" }
                }
                HelpDisclosure { summary: "Where do I get this?",
                    p { "Create a fine-grained or classic token with repo scope." }
                    ExternalLink { href: "https://github.com/settings/tokens", label: "github.com/settings/tokens" }
                }
            } else {
                fieldset {
                    legend { "App owner" }
                    label { input { r#type: "radio", name: "github_owner", checked: matches!(form.owner, GithubOwner::Personal),
                        onchange: move |_| state.write().github.owner = GithubOwner::Personal
                    }, "Personal account" }
                    label { input { r#type: "radio", name: "github_owner", checked: matches!(form.owner, GithubOwner::Org { .. }),
                        onchange: move |_| state.write().github.owner = GithubOwner::Org { slug: String::new() }
                    }, "Organization" }
                }
                if let GithubOwner::Org { slug } = &form.owner {
                    Field { label: "Organization slug",
                        input { class: INPUT_CLASS, id: "github_org_slug", name: "github_org_slug", aria_label: "Organization slug", placeholder: "acme", value: slug.clone(),
                            oninput: move |event| state.write().github.owner = GithubOwner::Org { slug: event.value() }
                        }
                    }
                }
                Field { label: "Allowed GitHub username",
                    input { class: INPUT_CLASS, id: "github_allowed_username", name: "github_allowed_username", aria_label: "Allowed GitHub username", value: form.allowed_username.clone(),
                        oninput: move |event| state.write().github.allowed_username = event.value()
                    }
                }
                if !snapshot.canonical_url.is_empty() {
                    p { class: "install-note",
                        "After creating the app, GitHub will redirect back to "
                        code { "{snapshot.canonical_url}" }
                        "."
                    }
                }
            }
        }
    }
}
