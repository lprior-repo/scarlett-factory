use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{api, routes::{Route, return_to_route}, shell::Redirect};

#[derive(Deserialize)]
struct Capabilities { login: Option<Login> }
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    #[serde(default)]
    credentials: bool,
    #[serde(default)]
    sign_up: bool,
    #[serde(default)]
    sso: bool,
}

async fn signin_options() -> Result<Option<Login>, api::ApiError> {
    let options = api::get::<Capabilities>("/api/auth/capabilities").await?;
    if let Some(login) = options.login {
        let user = api::get::<Option<Value>>("/api/auth/me").await?;
        return Ok(if user.is_some() { None } else { Some(login) });
    }
    use crate::settings::{AccountState, load_account};
    Ok(match load_account().await? {
        AccountState::SignedOut => Some(Login { credentials: false, sign_up: false, sso: false }),
        AccountState::SignedIn(_) | AccountState::AuthDisabled(_) => None,
    })
}

#[component]
pub(crate) fn SigninScreen(return_to: Option<String>) -> Element {
    let mut options = use_resource(signin_options);
    let destination = return_to_route(return_to.as_deref()).map_or(Route::Home {}, |route| route);
    rsx! {
        match &*options.read() {
            None => rsx! { p { role: "status", "Loading sign-in options…" } },
            Some(Ok(None)) => rsx! { Redirect { to: destination } },
            Some(Err(error)) => rsx! {
                {crate::ui::problem_notice(error)}
                button { r#type: "button", onclick: move |_| options.restart(), "Retry" }
            },
            Some(Ok(Some(login))) => rsx! {
                main { class: "signin", "data-testid": "signin", aria_labelledby: "signin-heading",
                    h1 { id: "signin-heading", "Sign in to Scarlett" }
                    if login.credentials { CredentialsSignin { destination } }
                    if login.sso { a { href: "/api/auth/sso/login", "Sign in with single sign-on" } }
                    if login.sign_up { Link { to: Route::Signup { returnTo: return_to }, "Create an account" } }
                    if !login.credentials && !login.sso { p { "Sign-in is not enabled on this server." } }
                }
            },
        }
    }
}

#[component]
fn CredentialsSignin(destination: Route) -> Element {
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let navigator = use_navigator();
    rsx! {
        form { onsubmit: move |event: FormEvent| {
            event.prevent_default();
            if *busy.peek() { return; }
            let Some(email) = crate::ui::form_text(&event, "email") else { return; };
            let Some(password) = crate::ui::form_text(&event, "password") else { return; };
            let destination = destination.clone();
            busy.set(true);
            failure.set(None);
            spawn(async move {
                let body = json!({"email": email, "password": password});
                match api::post::<Value>("/api/auth/credentials/sign-in", &body).await {
                    Ok(_) => { navigator.replace(destination); }
                    Err(error) => failure.set(Some(error.to_string())),
                }
                busy.set(false);
            });
        },
            label { "Email" input { name: "email", r#type: "email", required: true, maxlength: 254, autocomplete: "email" } }
            label { "Password" input { name: "password", r#type: "password", required: true, maxlength: 1024, autocomplete: "current-password" } }
            if let Some(error) = failure() { p { role: "alert", "{error}" } }
            button { r#type: "submit", disabled: busy(), "Sign in" }
        }
    }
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
