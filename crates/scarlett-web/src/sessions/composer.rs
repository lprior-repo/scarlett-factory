use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{ErrorNotice, api};

#[derive(Deserialize)]
struct Accepted {
    ok: bool,
}

#[component]
pub(super) fn Composer(
    session_id: String,
    thread_id: String,
    active: bool,
    on_sent: EventHandler<()>,
) -> Element {
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let url = format!("{}/messages", super::session_url(&session_id));

    rsx! {
        form { class: "session-composer",
            onsubmit: move |event| {
                event.prevent_default();
                let message = draft.peek().trim().to_owned();
                if !active || message.is_empty() || *sending.peek() {
                    return;
                }
                sending.set(true);
                error.set(None);
                let url = url.clone();
                let body = json!({"message": message, "threadId": thread_id});
                spawn(async move {
                    match api::post::<Accepted>(&url, &body).await {
                        Ok(response) if response.ok => {
                            draft.set(String::new());
                            on_sent.call(());
                        }
                        Ok(_) => error.set(Some("The session did not accept the message.".into())),
                        Err(failure) => error.set(Some(failure.to_string())),
                    }
                    sending.set(false);
                });
            },
            label { r#for: "session-message", "Message" }
            textarea { id: "session-message", rows: 3, value: "{draft}", disabled: sending(),
                oninput: move |event| draft.set(event.value()),
            }
            button { r#type: "submit", disabled: !active || sending() || draft.read().trim().is_empty(),
                if sending() { "Sending…" } else { "Send message" }
            }
            if let Some(message) = error() {
                ErrorNotice { message }
            }
        }
    }
}
