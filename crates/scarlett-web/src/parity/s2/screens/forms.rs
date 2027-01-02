use dioxus::prelude::*;

use super::super::model::{CredentialMode, ObjectStoreProvider, SandboxProvider, State};
use super::super::ui::{Field, INPUT_CLASS, OptionCard, PasswordInput};
use super::layout::StepPanel;

#[component]
pub fn ServerScreen(state: Signal<State>, on_submit: EventHandler<()>) -> Element {
    let snapshot = state.read().clone();
    rsx! {
        StepPanel {
            test_id: "install-server",
            heading: "Confirm the public URL",
            description: "This is where operators will reach Scarlett after setup. It's also the redirect target for the GitHub App callback.",
            back: Some("/install/welcome"),
            submitting: snapshot.submitting,
            submitting_label: "Saving...",
            submit_label: "Continue",
            error: snapshot.save_error.clone(),
            on_submit: on_submit,
            Field { label: "Canonical URL", hint: "Auto-detected from forwarded headers when available.",
                input {
                    class: INPUT_CLASS,
                    r#type: "url",
                    id: "canonical_url",
                    name: "canonical_url",
                    aria_label: "Canonical URL",
                    placeholder: "https://scarlett.example.com",
                    value: snapshot.canonical_url.clone(),
                    oninput: move |event| state.write().canonical_url = event.value(),
                }
            }
        }
    }
}

#[component]
pub fn ObjectStoreScreen(state: Signal<State>, on_submit: EventHandler<()>) -> Element {
    let snapshot = state.read().clone();
    let form = snapshot.object_store.clone();
    let local = form.provider == ObjectStoreProvider::Local;
    let access_key = form.credential_mode == CredentialMode::AccessKey;
    rsx! {
        StepPanel {
            test_id: "install-object-store",
            heading: "Choose the shared object store",
            description: "This configures the backend for run artifacts. Scarlett still keeps its local storage root on disk.",
            back: Some("/install/server"),
            submitting: snapshot.submitting,
            submitting_label: if local { "Saving..." } else { "Checking access..." },
            submit_label: "Continue",
            error: snapshot.save_error.clone(),
            on_submit: on_submit,
            fieldset { class: "install-fields",
                legend { "Object store" }
                div { class: "install-cards",
                    OptionCard { title: "Local disk", body: "Uses the host filesystem for run artifacts.", selected: local,
                        on_select: move |_| state.write().object_store.provider = ObjectStoreProvider::Local
                    }
                    OptionCard { title: "AWS S3", body: "Uses one S3 bucket with the fixed artifacts/ prefix.", selected: !local,
                        on_select: move |_| state.write().object_store.provider = ObjectStoreProvider::S3
                    }
                }
            }
            if local {
                Field { label: "Local directory", hint: "Root for run artifacts.",
                    input { class: INPUT_CLASS, id: "object_store_local_root", name: "object_store_local_root", aria_label: "Local directory", placeholder: "Local object-store directory", value: form.local_root.clone(),
                        oninput: move |event| state.write().object_store.local_root = event.value()
                    }
                }
                p { class: "install-note", "Scarlett will store run artifacts under this directory." }
            } else {
                Field { label: "Bucket",
                    input { class: INPUT_CLASS, id: "object_store_bucket", name: "object_store_bucket", aria_label: "Bucket", value: form.bucket.clone(),
                        oninput: move |event| state.write().object_store.bucket = event.value()
                    }
                }
                Field { label: "Region",
                    input { class: INPUT_CLASS, id: "object_store_region", name: "object_store_region", aria_label: "Region", value: form.region.clone(),
                        oninput: move |event| state.write().object_store.region = event.value()
                    }
                }
                fieldset {
                    legend { "Credentials" }
                    label { input { r#type: "radio", name: "credential_mode", checked: !access_key,
                        onchange: move |_| state.write().object_store.credential_mode = CredentialMode::Runtime
                    }, "Use AWS runtime credentials" }
                    label { input { r#type: "radio", name: "credential_mode", checked: access_key,
                        onchange: move |_| state.write().object_store.credential_mode = CredentialMode::AccessKey
                    }, "Enter AWS access key credentials" }
                }
                if access_key {
                    Field { label: "AWS access key ID",
                        input { class: INPUT_CLASS, id: "aws_access_key_id", name: "aws_access_key_id", aria_label: "AWS access key ID", value: form.access_key_id.clone(),
                            oninput: move |event| state.write().object_store.access_key_id = event.value()
                        }
                    }
                    PasswordInput { name: "aws_secret_access_key", id: "aws_secret_access_key", aria_label: "AWS secret access key", value: form.secret_access_key.clone(),
                        on_change: move |value| state.write().object_store.secret_access_key = value
                    }
                }
            }
        }
    }
}

#[component]
pub fn SandboxScreen(state: Signal<State>, on_submit: EventHandler<()>) -> Element {
    let snapshot = state.read().clone();
    let form = snapshot.sandbox.clone();
    let docker = form.provider == SandboxProvider::Docker;
    rsx! {
        StepPanel {
            test_id: "install-sandbox",
            heading: "Choose the sandbox runtime",
            description: "Workflows run inside this sandbox. Docker uses the host daemon; Daytona runs each sandbox in its cloud.",
            back: Some("/install/object-store"),
            submitting: snapshot.submitting,
            submitting_label: if docker { "Saving..." } else { "Checking access..." },
            submit_label: "Continue",
            error: snapshot.save_error.clone(),
            on_submit: on_submit,
            fieldset { class: "install-fields",
                legend { "Sandbox runtime" }
                div { class: "install-cards",
                    OptionCard { title: "Docker", body: "Default. Uses the host Docker daemon to run sandbox containers.", selected: docker,
                        on_select: move |_| state.write().sandbox.provider = SandboxProvider::Docker
                    }
                    OptionCard { title: "Daytona", body: "Each run gets a managed Daytona cloud sandbox. Requires an API key.", selected: !docker,
                        on_select: move |_| state.write().sandbox.provider = SandboxProvider::Daytona
                    }
                }
            }
            label { class: "install-field",
                input { r#type: "checkbox", name: "sandbox_allow_local", checked: form.allow_local,
                    onchange: move |event| state.write().sandbox.allow_local = event.checked()
                }
                span { "Allow local sandboxes" }
                small { class: "install-hint", "Permit runs that use the local provider, which executes directly on the Scarlett host. The runtime selected above stays the default." }
            }
            if docker {
                p { class: "install-note", "Scarlett will use the host Docker daemon. Make sure the server has access to /var/run/docker.sock." }
            } else {
                Field { label: "Daytona API key", hint: "Stored in the vault and exported to workflows as DAYTONA_API_KEY.",
                    PasswordInput { name: "daytona_api_key", id: "daytona_api_key", aria_label: "Daytona API key", value: form.api_key.clone(),
                        on_change: move |value| state.write().sandbox.api_key = value
                    }
                }
            }
        }
    }
}
