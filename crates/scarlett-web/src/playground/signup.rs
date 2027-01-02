use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{api, routes::{Route, return_to_route}};

#[derive(Deserialize)]
struct Capabilities { login: Option<Login> }
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login { #[serde(default)] sign_up: bool }

#[component]
pub(crate) fn SignupLink(return_to: Option<String>) -> Element {
    rsx! { Link { to: Route::Signup { returnTo: return_to }, "Create an account" } }
}

#[component]
#[allow(non_snake_case)]
pub(crate) fn Signup(returnTo: Option<String>) -> Element {
    let mut capabilities = use_resource(|| async { api::get::<Capabilities>("/api/auth/capabilities").await });
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let destination = match return_to_route(returnTo.as_deref()) { Some(route) => route, None => Route::Home {} };
    let navigator = use_navigator();
    rsx! { main { class: "signin",
        h1 { "Create an account" }
        match &*capabilities.read() {
            None => rsx! { p { role: "status", "Loading sign-up options…" } },
            Some(Err(error)) => rsx! { p { role: "alert", "{error}" } button { onclick: move |_| capabilities.restart(), "Try again" } },
            Some(Ok(options)) if options.login.as_ref().is_some_and(|login| login.sign_up) => rsx! {
                form { onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if busy() { return; }
                    let Some(email) = crate::ui::form_text(&event, "email") else { return; };
                    let Some(password) = crate::ui::form_text(&event, "password") else { return; };
                    let Some(confirmation) = crate::ui::form_text(&event, "confirmation") else { return; };
                    if !passwords_match(&password, &confirmation) { failure.set(Some("Passwords do not match.".into())); return; }
                    let destination = destination.clone();
                    busy.set(true); failure.set(None);
                    spawn(async move {
                        match api::post::<Value>("/api/auth/credentials/sign-up", &json!({"email":email,"password":password})).await {
                            Ok(_) => { navigator.push(destination); },
                            Err(error) => failure.set(Some(error.to_string())),
                        }
                        busy.set(false);
                    });
                },
                    label { "Email" input { name: "email", r#type: "email", required: true, maxlength: 254, autocomplete: "email" } }
                    label { "Password" input { name: "password", r#type: "password", required: true, minlength: 12, maxlength: 1024, autocomplete: "new-password" } }
                    label { "Confirm password" input { name: "confirmation", r#type: "password", required: true, minlength: 12, maxlength: 1024, autocomplete: "new-password" } }
                    if let Some(error) = failure() { p { role: "alert", "{error}" } }
                    button { r#type: "submit", disabled: busy(), "Create account" }
                }
            },
            Some(Ok(_)) => rsx! { p { "Account registration is not enabled on this server." } },
        }
        Link { to: Route::Signin { returnTo: returnTo.clone() }, "Sign in" }
    } }
}

fn passwords_match(password: &str, confirmation: &str) -> bool {
    password == confirmation
}

#[cfg(test)]
#[path = "signup_tests.rs"]
mod tests;
