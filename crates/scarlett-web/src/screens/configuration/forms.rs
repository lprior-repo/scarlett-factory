use dioxus::prelude::*;

use super::api::SecretType;
use super::common::{FormFooter, InlineError};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VariableValues {
    pub name: String,
    pub value: String,
    pub description: String,
}

impl VariableValues {
    pub fn validate(&self, edit: bool) -> Result<(), String> {
        if self.name.trim().is_empty() && !edit {
            Err("A variable name is required.".to_owned())
        } else {
            Ok(())
        }
    }

    pub fn is_dirty(&self, original: &Self) -> bool {
        self.value != original.value || self.description != original.description
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct VariableFormProps {
    pub values: VariableValues,
    pub edit: bool,
    pub dirty: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub cancel_path: String,
    pub on_change: EventHandler<VariableValues>,
    pub on_submit: EventHandler<VariableValues>,
}

#[component]
pub fn VariableForm(props: VariableFormProps) -> Element {
    let valid = props.values.validate(props.edit).is_ok();
    let can_submit = valid && (if props.edit { props.dirty } else { true }) && !props.busy;
    let values = props.values.clone();
    let on_change = props.on_change;
    let on_submit = props.on_submit;
    let busy = props.busy;
    let name_values = values.clone();
    let value_values = values.clone();
    let description_values = values.clone();
    let submit_values = values.clone();
    rsx! {
        form {
            class: "flex max-w-2xl flex-col gap-4 rounded-md border border-line p-4",
            onsubmit: move |event| {
                event.prevent_default();
                if can_submit { on_submit.call(submit_values.clone()); }
            },
            h2 { class: "text-lg font-semibold", if props.edit { "Edit variable" } else { "New variable" } }
            InlineError { message: props.error.clone() }
            if props.edit {
                div { class: "flex flex-col gap-1",
                    span { class: "text-sm font-medium", "Name" }
                    span { class: "font-mono text-sm", "{values.name}" }
                    p { class: "text-xs text-fg-muted", "The variable name cannot be changed. Delete and recreate to rename." }
                }
            } else {
                label { class: "flex flex-col gap-1 text-sm font-medium", "Name"
                    input {
                        aria_label: "Variable name", required: true, disabled: props.busy,
                        class: "rounded-md border border-line bg-transparent px-2 py-1 font-mono text-sm",
                        value: "{values.name}", placeholder: "DEFAULT_BRANCH",
                        oninput: move |event| {
                            let mut next = name_values.clone(); next.name = event.value(); on_change.call(next);
                        },
                    }
                }
            }
            label { class: "flex flex-col gap-1 text-sm font-medium", "Value"
                textarea {
                    aria_label: "Variable value", disabled: props.busy, rows: "3",
                    class: "rounded-md border border-line bg-transparent px-2 py-1 font-mono text-sm",
                    value: "{values.value}",
                    oninput: move |event| {
                        let mut next = value_values.clone(); next.value = event.value(); on_change.call(next);
                    },
                }
                p { class: "text-xs text-fg-muted", "Stored as-is. Empty values are allowed." }
            }
            label { class: "flex flex-col gap-1 text-sm font-medium", "Description"
                input {
                    aria_label: "Variable description", disabled: props.busy,
                    class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                    value: "{values.description}",
                    oninput: move |event| {
                        let mut next = description_values.clone(); next.description = event.value(); on_change.call(next);
                    },
                }
            }
            FormFooter {
                cancel_path: props.cancel_path.clone(),
                submit_label: if props.edit { "Save changes".to_owned() } else { "Save variable".to_owned() },
                pending_label: "Saving…",
                busy: props.busy,
                can_submit,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretValues {
    pub name: String,
    pub value: String,
    pub kind: SecretType,
    pub description: String,
}

impl Default for SecretValues {
    fn default() -> Self {
        Self {
            name: String::new(),
            value: String::new(),
            kind: SecretType::Token,
            description: String::new(),
        }
    }
}

impl SecretValues {
    pub fn validate(&self) -> bool {
        !self.name.trim().is_empty() && !self.value.is_empty()
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct SecretFormProps {
    pub values: SecretValues,
    pub busy: bool,
    pub error: Option<String>,
    pub cancel_path: String,
    pub on_change: EventHandler<SecretValues>,
    pub on_submit: EventHandler<SecretValues>,
}

#[component]
pub fn SecretForm(props: SecretFormProps) -> Element {
    let valid = props.values.validate();
    let can_submit = valid && !props.busy;
    let is_file = props.values.kind == SecretType::File;
    let values = props.values.clone();
    let on_change = props.on_change;
    let on_submit = props.on_submit;
    let busy = props.busy;
    let kind_values = values.clone();
    let name_values = values.clone();
    let value_values = values.clone();
    let description_values = values.clone();
    let submit_values = values.clone();
    let name_label = if is_file { "Destination path" } else { "Name" };
    let name_placeholder = if is_file {
        "/home/run_api/.netrc"
    } else {
        "OPENAI_API_KEY"
    };
    let name_help = if is_file {
        "Absolute path where the file is written inside the run sandbox."
    } else {
        "Environment variable name exposed to runs (letters, digits, underscores)."
    };
    rsx! {
        form {
            class: "flex max-w-2xl flex-col gap-4 rounded-md border border-line p-4",
            onsubmit: move |event| {
                event.prevent_default();
                if can_submit { on_submit.call(submit_values.clone()); }
            },
            h2 { class: "text-lg font-semibold", "New secret" }
            InlineError { message: props.error.clone() }
            label { class: "flex flex-col gap-1 text-sm font-medium", "Type"
                select {
                    aria_label: "Type", disabled: props.busy,
                    class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                    value: if is_file { "file" } else { "token" },
                    onchange: move |event| {
                        let mut next = kind_values.clone();
                        next.kind = if event.value() == "file" { SecretType::File } else { SecretType::Token };
                        on_change.call(next);
                    },
                    option { value: "token", "Token (environment variable)" }
                    option { value: "file", "File" }
                }
                p { class: "text-xs text-fg-muted", "Tokens are exposed as environment variables; files are written to a path inside the sandbox." }
            }
            label { class: "flex flex-col gap-1 text-sm font-medium", "{name_label}"
                input {
                    aria_label: "{name_label}", required: true, disabled: props.busy,
                    autocomplete: "off", spellcheck: "false",
                    class: "rounded-md border border-line bg-transparent px-2 py-1 font-mono text-sm",
                    value: "{values.name}", placeholder: "{name_placeholder}",
                    oninput: move |event| {
                        let mut next = name_values.clone(); next.name = event.value(); on_change.call(next);
                    },
                }
                p { class: "text-xs text-fg-muted", "{name_help}" }
            }
            label { class: "flex flex-col gap-1 text-sm font-medium", "Value"
                textarea {
                    aria_label: "Secret value", required: true, disabled: props.busy,
                    autocomplete: "off", spellcheck: "false",
                    rows: if is_file { "6" } else { "2" },
                    class: "rounded-md border border-line bg-transparent px-2 py-1 font-mono text-sm",
                    value: "{values.value}",
                    oninput: move |event| {
                        let mut next = value_values.clone(); next.value = event.value(); on_change.call(next);
                    },
                }
                p { class: "text-xs text-fg-muted", "Stored as-is and never shown again. Replace or delete it later if it needs to change." }
            }
            label { class: "flex flex-col gap-1 text-sm font-medium", "Description"
                input {
                    aria_label: "Secret description", disabled: props.busy,
                    class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                    value: "{values.description}",
                    oninput: move |event| {
                        let mut next = description_values.clone(); next.description = event.value(); on_change.call(next);
                    },
                }
                p { class: "text-xs text-fg-muted", "Helps operators recognize what this secret is for." }
            }
            FormFooter {
                cancel_path: props.cancel_path.clone(),
                submit_label: "Save secret".to_owned(),
                pending_label: "Saving…",
                busy: props.busy,
                can_submit,
            }
        }
    }
}

pub fn variable_edit_values(name: &str, value: &str, description: Option<&str>) -> VariableValues {
    VariableValues {
        name: name.to_owned(),
        value: value.to_owned(),
        description: description.unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_name_only_requires_non_empty() {
        assert!(
            VariableValues {
                name: "   ".into(),
                value: String::new(),
                description: String::new()
            }
            .validate(false)
            .is_err()
        );
        assert!(
            VariableValues {
                name: "bad name".into(),
                value: String::new(),
                description: String::new()
            }
            .validate(false)
            .is_ok()
        );
        assert!(
            VariableValues {
                name: "GOOD_NAME".into(),
                value: String::new(),
                description: String::new()
            }
            .validate(false)
            .is_ok()
        );
    }

    #[test]
    fn variable_edit_is_dirty_only_when_value_or_description_changes() {
        let original = variable_edit_values("X", "1", Some("desc"));
        assert!(!original.is_dirty(&original));
        assert!(
            VariableValues {
                value: "2".into(),
                ..original.clone()
            }
            .is_dirty(&original)
        );
        assert!(
            VariableValues {
                description: "other".into(),
                ..original.clone()
            }
            .is_dirty(&original)
        );
    }

    #[test]
    fn secret_requires_name_and_value() {
        assert!(!SecretValues::default().validate());
        assert!(
            !SecretValues {
                name: "TOKEN".into(),
                ..SecretValues::default()
            }
            .validate()
        );
        assert!(
            SecretValues {
                name: "TOKEN".into(),
                value: "v".into(),
                ..SecretValues::default()
            }
            .validate()
        );
    }
}
