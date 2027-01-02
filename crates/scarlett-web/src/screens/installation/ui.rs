use dioxus::prelude::*;

pub const INPUT_CLASS: &str = "install-input";
pub const PRIMARY_BUTTON_CLASS: &str = "install-button install-primary";
pub const SECONDARY_BUTTON_CLASS: &str = "install-button install-secondary";

pub const INSTALL_CSS: &str = r#"
.install-root{min-height:100dvh;padding:3rem 1rem;color:var(--text);background:var(--canvas)}
.install-column{width:100%;max-width:36rem;margin:0 auto}.install-token-column{max-width:28rem}
.install-brand{display:flex;align-items:center;gap:.75rem;color:var(--muted)}
.install-content{margin-top:2.5rem}.install-form,.install-fields{display:grid;gap:1.25rem}
.install-heading{margin-bottom:0}.install-description{max-width:56ch;color:var(--muted);line-height:1.65}
.install-field{display:grid;gap:.5rem}.install-field-head{display:flex;flex-wrap:wrap;justify-content:space-between;gap:.5rem}
.install-hint,.install-help{color:var(--muted);font-size:.75rem}.install-input{width:100%;font-family:ui-monospace,monospace}
.install-password{position:relative}.install-password input{padding-right:3rem;width:100%}
.install-reveal{position:absolute;right:0;top:0;bottom:0;border:0;background:transparent}
.install-actions{display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:.75rem;padding-top:.5rem}
.install-action-group{display:flex;align-items:center;flex-wrap:wrap;gap:.75rem;margin-left:auto}
.install-button{display:inline-flex;align-items:center;justify-content:center;gap:.5rem;text-decoration:none}
.install-primary{background:var(--primary);color:var(--on-primary);border-color:transparent}
.install-secondary{background:var(--panel);color:var(--text)}
.install-error{padding:.75rem 1rem;border:1px solid var(--error);border-radius:var(--radius);color:var(--error)}
.install-cards{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:.75rem;margin-top:.75rem}
.install-card{display:flex;align-items:flex-start;gap:.75rem;text-align:left;background:var(--soft);height:100%}
.install-card[aria-pressed=true]{border-color:var(--accent);background:var(--selected)}
.install-card-body{display:grid;gap:.25rem;min-width:0}.install-card-title{font-weight:600}.install-card-text{font-size:.75rem;color:var(--muted)}
.install-note{padding:.75rem 1rem;border-radius:var(--radius);background:var(--soft);color:var(--muted);overflow-wrap:anywhere}
.install-list{list-style:none;padding:0;margin:2.5rem 0;border-block:1px solid var(--rule)}
.install-list li{display:flex;gap:1rem;padding:1rem 0;border-bottom:1px solid var(--rule)}.install-list li:last-child{border:0}
.install-number{display:grid;place-items:center;flex:none;width:1.5rem;height:1.5rem;border-radius:50%;background:var(--soft)}
.install-stepper{margin-top:2rem}.install-stepper-mobile{display:block}.install-stepper-desktop{display:none}
.install-progress{height:.25rem;background:var(--soft);border-radius:1rem;overflow:hidden;margin-top:.5rem}
.install-progress>span{display:block;height:100%;background:var(--accent)}
.install-summary{border-block:1px solid var(--rule);margin:0}.install-summary>div{display:grid;grid-template-columns:minmax(7rem,1fr) 2fr;gap:1rem;padding:1rem 0;border-bottom:1px solid var(--rule)}
.install-summary>div:last-child{border:0}.install-summary dt{color:var(--muted)}.install-summary dd{margin:0;min-width:0;overflow-wrap:anywhere}
.install-mono,code,pre{font-family:ui-monospace,monospace}.install-token{overflow-x:auto;max-width:100%;padding:.75rem;background:var(--soft);border-radius:var(--radius)}
.install-copy-row{display:flex;align-items:stretch;gap:.5rem;min-width:0}.install-copy-row pre{flex:1;min-width:0;margin:0}
.install-help-details{margin-top:.5rem}.install-help-details summary{color:var(--muted);font-size:.75rem}
.install-spinner{display:inline-block;width:1rem;height:1rem;border:2px solid currentColor;border-right-color:transparent;border-radius:50%;animation:install-spin 1s linear infinite}
@keyframes install-spin{to{transform:rotate(360deg)}}
@media(min-width:40rem){.install-stepper-mobile{display:none}.install-stepper-desktop{display:flex;gap:.5rem;list-style:none;padding:0}.install-stepper-desktop li{display:flex;align-items:center;gap:.25rem;font-size:.75rem}}
@media(max-width:30rem){.install-root{padding:2rem 1rem}.install-cards{grid-template-columns:1fr}.install-actions{align-items:stretch}.install-action-group{margin-left:0}.install-summary>div{grid-template-columns:1fr;gap:.25rem}}
"#;

#[component]
pub fn LoadingState() -> Element {
    rsx! {
        div { class: "install-note", role: "status",
            span { class: "install-spinner", aria_hidden: "true" }
            " Connecting to install session…"
        }
    }
}

#[component]
pub fn ErrorMessage(message: String) -> Element {
    rsx! { div { class: "install-error", role: "alert", "{message}" } }
}

#[component]
pub fn Spinner() -> Element {
    rsx! { span { class: "install-spinner", aria_hidden: "true" } }
}

#[component]
pub fn Field(label: String, #[props(default)] hint: Option<String>, children: Element) -> Element {
    rsx! {
        label { class: "install-field",
            span { class: "install-field-head",
                span { "{label}" }
                if let Some(hint) = hint { span { class: "install-hint", "{hint}" } }
            }
            {children}
        }
    }
}

#[component]
pub fn PasswordInput(
    name: String,
    value: String,
    on_change: EventHandler<String>,
    #[props(default)] id: Option<String>,
    #[props(default)] placeholder: Option<String>,
    #[props(default)] aria_label: Option<String>,
) -> Element {
    let mut visible = use_signal(|| false);
    let input_type = if visible() { "text" } else { "password" };
    rsx! {
        div { class: "install-password",
            input {
                r#type: input_type,
                id: id.clone(),
                name,
                aria_label: aria_label.clone(),
                value,
                placeholder: placeholder.clone(),
                autocomplete: "off",
                spellcheck: "false",
                class: INPUT_CLASS,
                oninput: move |event| on_change.call(event.value()),
            }
            button {
                r#type: "button",
                class: "install-reveal",
                aria_label: if visible() { "Hide value" } else { "Show value" },
                onclick: move |_| visible.toggle(),
                if visible() { "Hide" } else { "Show" }
            }
        }
    }
}

#[component]
pub fn OptionCard(
    title: String,
    body: String,
    selected: bool,
    on_select: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "install-card",
            aria_pressed: selected.to_string(),
            onclick: move |_| on_select.call(()),
            span { class: "install-card-body",
                span { class: "install-card-title", "{title}" }
                span { class: "install-card-text", "{body}" }
            }
        }
    }
}

#[component]
pub fn HelpDisclosure(summary: String, children: Element) -> Element {
    rsx! { details { class: "install-help-details", summary { "{summary}" }, div { class: "install-help", {children} } } }
}

#[component]
pub fn ExternalLink(href: String, label: String) -> Element {
    rsx! { a { href, target: "_blank", rel: "noopener noreferrer", "{label}" } }
}

#[component]
pub fn SummaryRow(
    label: String,
    value: String,
    #[props(default)] mono: bool,
    #[props(default)] action: Option<Element>,
) -> Element {
    rsx! {
        div {
            dt { "{label}" }
            dd {
                span { class: if mono { "install-mono" } else { "" }, "{value}" }
                {action}
            }
        }
    }
}

#[component]
pub fn CopyButton(value: String, #[props(default = "Copy token".into())] label: String) -> Element {
    let mut copied = use_signal(|| false);
    rsx! {
        button {
            r#type: "button",
            aria_label: if copied() { "Copied" } else { label.as_str() },
            title: if copied() { "Copied" } else { label.as_str() },
            onclick: move |_| {
                let value = value.clone();
                spawn(async move {
                    if copy_text(&value).await {
                        copied.set(true);
                        gloo_timers::future::TimeoutFuture::new(1500).await;
                        copied.set(false);
                    }
                });
            },
            if copied() { "Copied" } else { "Copy" }
        }
    }
}

async fn copy_text(value: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(window) = web_sys::window() else {
            return false;
        };
        if window.is_secure_context() {
            return wasm_bindgen_futures::JsFuture::from(
                window.navigator().clipboard().write_text(value),
            )
            .await
            .is_ok();
        }
        return legacy_copy(&window, value);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = value;
        false
    }
}

#[cfg(target_arch = "wasm32")]
fn legacy_copy(window: &web_sys::Window, value: &str) -> bool {
    use wasm_bindgen::JsCast;

    let Some(document) = window.document() else {
        return false;
    };
    let Ok(textarea) = document.create_element("textarea") else {
        return false;
    };
    let Some(textarea) = textarea.dyn_ref::<web_sys::HtmlTextAreaElement>() else {
        return false;
    };
    textarea.set_value(value);
    textarea
        .set_attribute("style", "position:fixed;opacity:0")
        .ok();
    let Some(body) = document.body() else {
        return false;
    };
    if body.append_child(textarea).is_err() {
        return false;
    }
    textarea.select();
    let copied = document
        .dyn_ref::<web_sys::HtmlDocument>()
        .is_some_and(|document| document.exec_command("copy").unwrap_or(false));
    textarea.remove();
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(component: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(component);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[component]
    fn PrimitivesFixture() -> Element {
        rsx! {
            Field { label: "Canonical URL", hint: "Detected automatically",
                PasswordInput { name: "canonical_url", value: "secret", on_change: |_| {}, aria_label: "Canonical URL" }
            }
            ErrorMessage { message: "Try again" }
            OptionCard { title: "Local disk", body: "Host filesystem", selected: true, on_select: |_| {} }
        }
    }

    #[component]
    fn CopyFixture() -> Element {
        rsx! { CopyButton { value: "value", label: "Copy server URL" } }
    }

    #[test]
    fn primitives_expose_accessible_controls_and_narrow_layout() {
        let html = render(PrimitivesFixture);
        assert!(html.contains("Canonical URL"));
        assert!(html.contains("type=\"password\""));
        assert!(html.contains("aria-label=\"Show value\""));
        assert!(html.contains("role=\"alert\""));
        assert!(html.contains("aria-pressed=\"true\""));
        assert!(INSTALL_CSS.contains("@media(max-width:30rem)"));
        assert!(INSTALL_CSS.contains("grid-template-columns:1fr"));
        assert!(INSTALL_CSS.contains("flex-wrap:wrap"));
    }

    #[test]
    fn loading_and_copy_controls_are_rendered() {
        let loading = render(LoadingState);
        assert!(loading.contains("Connecting to install session…"));
        assert!(loading.contains("role=\"status\""));
        let copy = render(CopyFixture);
        assert!(copy.contains("aria-label=\"Copy server URL\""));
        assert!(copy.contains("title=\"Copy server URL\""));
        assert!(copy.contains("type=\"button\""));
    }
}
