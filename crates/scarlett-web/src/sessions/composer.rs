use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{api, shell::ErrorNotice};

#[derive(Deserialize)]
struct Accepted {
    ok: bool,
}

fn draft_after_send(current: &str, submitted: &str, succeeded: bool) -> String {
    if succeeded && current == submitted {
        String::new()
    } else {
        current.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_clears_only_on_success_with_unchanged_text() {
        assert_eq!(draft_after_send("hello", "hello", true), "");
        assert_eq!(draft_after_send("hello", "hello", false), "hello");
        assert_eq!(draft_after_send("edited", "hello", true), "edited");
    }
}

#[component]
pub(super) fn Composer(
    session_id: String,
    thread_id: String,
    active: bool,
    running: bool,
    on_sent: EventHandler<()>,
) -> Element {
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut stopping = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let action = if running { "steer" } else { "messages" };
    let url = format!("{}/{action}", super::session_url(&session_id));
    let abort_url = format!("{}/abort", super::session_url(&session_id));
    let stop_thread = thread_id.clone();

    rsx! {
        form { class: "session-composer",
            onsubmit: move |event| {
                event.prevent_default();
                let submitted = draft.peek().clone();
                let message = submitted.trim();
                if (!active && !running) || message.is_empty() || *sending.peek() || *stopping.peek() {
                    return;
                }
                sending.set(true);
                error.set(None);
                let url = url.clone();
                let body = json!({"message": message});
                let thread_id = thread_id.clone();
                spawn(async move {
                    let current = draft.peek().clone();
                    match api::thread_request::<Accepted>(gloo_net::http::Request::post(&url), &thread_id, Some(&body)).await {
                        Ok(response) if response.ok => {
                            draft.set(draft_after_send(&current, &submitted, true));
                            on_sent.call(());
                        }
                        Ok(_) => {
                            draft.set(draft_after_send(&current, &submitted, false));
                            error.set(Some("The session did not accept the message.".into()));
                        }
                        Err(failure) => {
                            draft.set(draft_after_send(&current, &submitted, false));
                            error.set(Some(failure.to_string()));
                        }
                    }
                    sending.set(false);
                });
            },
            label { r#for: "session-message", "Message" }
            textarea { id: "session-message", rows: 3, value: "{draft}",
                placeholder: if running { "Steer the agent" } else { "Message" },
                oninput: move |event| draft.set(event.value()),
            }
            div { class: "session-page-nav",
                if running {
                    button { r#type: "button", "data-testid": "session-stop", disabled: stopping(),
                    onclick: move |_| {
                        if *stopping.peek() {
                            return;
                        }
                        stopping.set(true);
                        error.set(None);
                        let abort_url = abort_url.clone();
                        let thread_id = stop_thread.clone();
                        spawn(async move {
                            match api::thread_request::<Accepted>(gloo_net::http::Request::post(&abort_url), &thread_id, None).await {
                                Ok(response) if response.ok => on_sent.call(()),
                                Ok(_) => error.set(Some("The turn could not be stopped.".into())),
                                Err(failure) => error.set(Some(failure.to_string())),
                            }
                            stopping.set(false);
                        });
                    },
                        if stopping() { "Stopping…" } else { "Stop" }
                    }
                }
                crate::ui::Button { primary: true, submit: true, disabled: (!active && !running) || sending() || stopping() || draft.read().trim().is_empty(),
                    if sending() { "Sending…" } else { "Send message" }
                }
            }
            if let Some(message) = error() {
                ErrorNotice { message }
            }
        }
    }
}
