use dioxus::prelude::*;

use super::super::ui::{ErrorMessage, Field, LoadingState, PRIMARY_BUTTON_CLASS, Spinner};
use super::super::{InstallScreen, RouteMetadata, STEPS};

#[component]
pub fn InstallLayout(
    screen: InstallScreen,
    session: Option<super::super::model::Session>,
    children: Element,
) -> Element {
    rsx! {
        main { class: "install-root", "data-testid": "install-layout",
            div { class: "install-column",
                header { class: "install-brand", strong { "Scarlett" }, span { "Install" } }
                if metadata(screen).step.is_some() {
                    Stepper { screen: screen, session: session }
                }
                div { class: "install-content", {children} }
            }
        }
    }
}

#[component]
pub fn Stepper(screen: InstallScreen, session: Option<super::super::model::Session>) -> Element {
    let Some(step) = metadata(screen).step else {
        return rsx! {};
    };
    let current = step - 1;
    let completed = session
        .as_ref()
        .map(|session| session.completed_steps.clone())
        .unwrap_or_default();
    rsx! {
        nav { class: "install-stepper", aria_label: "Install progress",
            div { class: "install-stepper-mobile",
                if let Some((label, _, _)) = STEPS.get(current) {
                    "Step {current + 1} of 6 · {label}"
                }
            }
            ol { class: "install-stepper-desktop",
                for (index, (label, _, path)) in STEPS.iter().enumerate() {
                    li { key: "{path}",
                        if index <= current || completed.iter().any(|step| Some(step.as_str()) == step_name(index)) {
                            Link {
                                to: *path,
                                aria_current: if index == current { "step" } else { "false" },
                                if completed.iter().any(|step| Some(step.as_str()) == step_name(index)) { "✓ " }
                                "{label}"
                            }
                        } else {
                            span { class: "install-step-disabled", aria_disabled: "true",
                                "{label}"
                            }
                        }
                    }
                }
            }
            div { class: "install-progress", aria_hidden: "true",
                span { style: "width:{((current + 1) * 100 / 6)}%" }
            }
        }
    }
}

fn step_name(index: usize) -> Option<&'static str> {
    [
        "server",
        "object_store",
        "sandbox",
        "llm",
        "github",
        "review",
    ]
    .get(index)
    .copied()
}

#[component]
pub fn StepPanel(
    test_id: String,
    heading: String,
    description: String,
    back: Option<&'static str>,
    submitting: bool,
    submitting_label: String,
    submit_label: String,
    error: Option<String>,
    on_submit: EventHandler<()>,
    secondary: Option<Element>,
    children: Element,
) -> Element {
    rsx! {
        section { "data-testid": test_id,
            h1 { class: "install-heading", "{heading}" }
            p { class: "install-description", "{description}" }
            form {
                class: "install-form",
                onsubmit: move |event| {
                    event.prevent_default();
                    on_submit.call(());
                },
                {children}
                if let Some(error) = error { ErrorMessage { message: error } }
                div { class: "install-actions",
                    if let Some(back) = back { Link { class: "install-back", to: back, "Back" } }
                    div { class: "install-action-group",
                        {secondary}
                        button { class: PRIMARY_BUTTON_CLASS, r#type: "submit", disabled: submitting,
                            if submitting { Spinner {} }
                            if submitting { "{submitting_label}" } else { "{submit_label}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn TokenEntryScreen(
    manual_token: String,
    error: Option<String>,
    on_change: EventHandler<String>,
    on_submit: EventHandler<()>,
) -> Element {
    rsx! {
        InstallLayout { screen: InstallScreen::Welcome, session: None,
            section { "data-testid": "install-token-gate",
                h1 { "Finish configuring this Scarlett server" }
                p { class: "install-description", "Find the one-time install token in your terminal, Docker logs, or platform log viewer, then paste it here to continue." }
                form { class: "install-form", onsubmit: move |event| { event.prevent_default(); on_submit.call(()); },
                    Field { label: "Install token",
                        super::super::ui::PasswordInput {
                            id: "install_token",
                            name: "install_token",
                            value: manual_token,
                            aria_label: "Install token",
                            placeholder: "Paste install token",
                            on_change: on_change,
                        }
                    }
                    if let Some(error) = error { ErrorMessage { message: error } }
                    button { class: PRIMARY_BUTTON_CLASS, r#type: "submit", "Continue" }
                }
                section {
                    h2 { "Where to find it" }
                    dl { class: "install-summary",
                        div { dt { "Local" }, dd { "Output of scarlett server start" } }
                        div { dt { "Docker" }, dd { code { "docker logs <container>" } } }
                        div { dt { "Hosted" }, dd { "Your platform's log viewer or journalctl" } }
                    }
                }
                footer { "Install mode is temporary and only available until setup completes." }
            }
        }
    }
}

#[component]
pub fn SessionLoading(test_id: String) -> Element {
    rsx! {
        InstallLayout { screen: InstallScreen::Welcome, session: None,
            section { "data-testid": test_id, LoadingState {} }
        }
    }
}

pub fn metadata(screen: InstallScreen) -> RouteMetadata {
    super::super::route_for_screen(screen)
}
