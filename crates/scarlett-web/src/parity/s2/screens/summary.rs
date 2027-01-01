use dioxus::prelude::*;

use super::super::InstallScreen;
use super::super::model::{Session, State};
use super::super::ui::{CopyButton, ErrorMessage, PRIMARY_BUTTON_CLASS, Spinner, SummaryRow};
use super::layout::InstallLayout;

#[component]
pub fn WelcomeScreen(session: Option<Session>) -> Element {
    let items = [
        ("Server URL", "Confirm where operators will reach Scarlett."),
        ("Object store", "Choose local disk or AWS S3 for artifacts."),
        (
            "Sandbox",
            "Choose Docker or Daytona for workflow execution.",
        ),
        (
            "LLMs",
            "Validate API keys for Anthropic, OpenAI, or Gemini.",
        ),
        ("GitHub", "Choose a personal access token or a GitHub App."),
        ("Review", "Double-check the plan, then write the files."),
    ];
    rsx! {
        InstallLayout { screen: InstallScreen::Welcome, session: session,
            section { "data-testid": "install-welcome",
                h1 { "Set up your Scarlett server" }
                p { class: "install-description", "A short walkthrough to confirm the public server URL, choose the shared object store and sandbox runtime, validate your LLM credentials, and connect GitHub. When you finish, Scarlett restarts into normal mode." }
                ol { class: "install-list",
                    for (index, (title, body)) in items.iter().enumerate() {
                        li { key: "{title}",
                            span { class: "install-number", "{index + 1}" }
                            div { strong { "{title}" }, p { "{body}" } }
                        }
                    }
                }
                a { class: PRIMARY_BUTTON_CLASS, href: "/install/server", "Start setup" }
            }
        }
    }
}

#[component]
pub fn GithubDoneScreen(session: Session) -> Element {
    let Some(github) = session.github.as_ref() else {
        return rsx! { Redirect { to: "/install/github" } };
    };
    if github.strategy != super::super::model::GithubStrategy::App {
        return rsx! { Redirect { to: "/install/github" } };
    }
    let owner = github
        .owner
        .as_ref()
        .map(|owner| owner.description())
        .unwrap_or_else(|| "Organization".into());
    let app = github
        .slug
        .clone()
        .or(github.app_name.clone())
        .unwrap_or_else(|| "GitHub App".into());
    let user = github
        .allowed_username
        .clone()
        .unwrap_or_else(|| "Unknown".into());
    rsx! {
        InstallLayout { screen: InstallScreen::GithubDone, session: Some(session),
            section { "data-testid": "install-github-done",
                h1 { "GitHub App connected" }
                p { class: "install-description", "The app credentials are staged. They'll be written into the runtime env file when the install finishes." }
                dl { class: "install-summary",
                    SummaryRow { label: "Owner", value: owner }
                    SummaryRow { label: "App", value: app }
                    SummaryRow { label: "Allowed user", value: user }
                }
                a { class: PRIMARY_BUTTON_CLASS, href: "/install/review", "Continue to review" }
            }
        }
    }
}

#[component]
pub fn Redirect(to: &'static str) -> Element {
    let controller = try_use_context::<super::super::controller::InstallController>();
    use_effect(move || {
        if let Some(controller) = &controller {
            controller.replace(to);
        }
    });
    rsx! {}
}

#[component]
pub fn ReviewScreen(
    state: State,
    error: Option<String>,
    submitting: bool,
    on_install: EventHandler<()>,
) -> Element {
    let session = state.session.as_ref();
    let server_url = State::review_server_url(session);
    let llm = State::llm_summary(session);
    let rows = [
        super::super::model::object_store_summary_rows(session),
        super::super::model::sandbox_summary_rows(session),
        super::super::model::github_summary_rows(session),
    ];
    rsx! {
        InstallLayout { screen: InstallScreen::Review, session: state.session.clone(),
            section { "data-testid": "install-review",
                h1 { "Review and install" }
                p { class: "install-description", "Confirm the plan below. Scarlett writes the configuration to disk, then restarts into normal mode." }
                form { class: "install-form", onsubmit: move |event| { event.prevent_default(); on_install.call(()); },
                    dl { class: "install-summary",
                        SummaryRow { label: "Server URL", value: server_url.clone(), mono: true,
                            action: rsx! { CopyButton { value: server_url, label: "Copy server URL" } }
                        }
                        for row in rows.into_iter().flatten() {
                            SummaryRow { key: "{row.0}", label: row.0, value: row.1, mono: row.2 }
                        }
                        SummaryRow { label: "LLM providers", value: llm }
                    }
                    if let Some(error) = error { ErrorMessage { message: error } }
                    div { class: "install-actions",
                        a { href: "/install/github", "Back" }
                        button { class: PRIMARY_BUTTON_CLASS, r#type: "submit", disabled: submitting,
                            if submitting { Spinner {} }
                            if submitting { "Installing" } else { "Install" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn FinishingScreen(state: State) -> Element {
    let Some(finish) = state.finish.clone() else {
        return rsx! { Redirect { to: "/install/review" } };
    };
    rsx! {
        InstallLayout { screen: InstallScreen::Finishing, session: state.session.clone(),
            section { "data-testid": "install-finishing",
                if state.timed_out {
                    h1 { "Install complete" }
                    p { class: "install-description", "The server didn't come back automatically. Start it manually and return to the URL below." }
                    div { class: "install-note", role: "alert",
                        "Run scarlett server start, then visit "
                        a { href: finish.restart_url.clone(), code { "{finish.restart_url}" } }
                        "."
                    }
                } else {
                    h1 { "Finishing up" }
                    p { class: "install-description", "Configuration written. Waiting for the server to restart into normal mode." }
                    div { class: "install-note", role: "status",
                        super::super::ui::Spinner {}
                        " Polling "
                        code { "/health" }
                        "…"
                    }
                }
                if let Some(token) = finish.dev_token {
                    section {
                        h2 { "Development token" }
                        p { "Use this to sign in after the server restarts." }
                        super::super::ui::CopyableToken { token: token }
                    }
                }
            }
        }
    }
}
