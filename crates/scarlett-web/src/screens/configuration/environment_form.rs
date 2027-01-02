use std::collections::BTreeMap;

use dioxus::prelude::*;

use super::api::{
    CreateEnvironmentRequest, DockerfileSource, Environment, EnvironmentSettings, ImageSettings,
    LifecycleSettings, NetworkSettings, ResourceSettings,
};
use super::common::{
    FormFooter, InlineError, KeyValueEditor, KeyValueEntry, id_is_valid, map_from_entries, optional,
};

pub const LOCAL_PROVIDER: &str = "local";
pub const DOCKER_PROVIDER: &str = "docker";
pub const DAYTONA_PROVIDER: &str = "daytona";
pub const BUNDLED_PROVIDERS: [&str; 3] = [LOCAL_PROVIDER, DOCKER_PROVIDER, DAYTONA_PROVIDER];

pub fn is_clone_based_provider(provider: &str) -> bool {
    provider != LOCAL_PROVIDER
}

pub fn provider_label(provider: &str) -> String {
    let mut chars = provider.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub fn compare_provider_kinds(left: &str, right: &str) -> std::cmp::Ordering {
    let rank = |kind: &str| {
        BUNDLED_PROVIDERS
            .iter()
            .position(|candidate| *candidate == kind)
            .unwrap_or(BUNDLED_PROVIDERS.len())
    };
    rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
}

pub fn creatable_providers(providers: &BTreeMap<String, bool>) -> Vec<String> {
    let mut kinds: Vec<String> = providers
        .iter()
        .filter(|(kind, enabled)| **enabled && is_clone_based_provider(kind))
        .map(|(kind, _)| kind.clone())
        .collect();
    kinds.sort_by(|left, right| compare_provider_kinds(left, right));
    kinds
}

pub fn provider_kind_is_valid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    valid(bytes[0])
        && bytes[0] != b'-'
        && valid(bytes[bytes.len() - 1])
        && bytes[bytes.len() - 1] != b'-'
        && bytes.iter().copied().all(valid)
}

pub fn parse_creatable_provider(value: Option<&str>) -> String {
    match value {
        Some(value) if provider_kind_is_valid(value) && is_clone_based_provider(value) => {
            value.to_owned()
        }
        _ => DOCKER_PROVIDER.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageSource {
    #[default]
    Image,
    Dockerfile,
}

impl ImageSource {
    pub fn parse(value: &str) -> Self {
        if value == "dockerfile" {
            Self::Dockerfile
        } else {
            Self::Image
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Dockerfile => "dockerfile",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentFormValues {
    pub id: String,
    pub provider: String,
    pub image_source: ImageSource,
    pub docker_ref: String,
    pub dockerfile: String,
    pub cpu: Option<i32>,
    pub memory: Option<String>,
    pub disk: Option<String>,
    pub block_network: bool,
    pub preserve: bool,
    pub stop_on_terminal: bool,
    pub auto_stop: String,
    pub labels: BTreeMap<String, String>,
    pub env_vars: Vec<KeyValueEntry>,
}

impl Default for EnvironmentFormValues {
    fn default() -> Self {
        Self {
            id: String::new(),
            provider: DOCKER_PROVIDER.to_owned(),
            image_source: ImageSource::Image,
            docker_ref: String::new(),
            dockerfile: String::new(),
            cpu: Some(4),
            memory: Some("8GB".to_owned()),
            disk: Some("16GB".to_owned()),
            block_network: false,
            preserve: false,
            stop_on_terminal: true,
            auto_stop: String::new(),
            labels: BTreeMap::new(),
            env_vars: Vec::new(),
        }
    }
}

impl EnvironmentFormValues {
    pub fn from_environment(environment: &Environment) -> Self {
        Self {
            id: environment.id.clone(),
            provider: environment.provider.clone(),
            image_source: if environment.image.dockerfile.is_some() {
                ImageSource::Dockerfile
            } else {
                ImageSource::Image
            },
            docker_ref: environment.image.docker.clone().unwrap_or_default(),
            dockerfile: environment
                .image
                .dockerfile
                .as_ref()
                .map(|source| source.value.clone())
                .unwrap_or_default(),
            cpu: environment.resources.cpu,
            memory: environment.resources.memory.clone(),
            disk: environment.resources.disk.clone(),
            block_network: environment.network.mode == "block",
            preserve: environment.lifecycle.preserve,
            stop_on_terminal: environment.lifecycle.stop_on_terminal,
            auto_stop: environment.lifecycle.auto_stop.clone().unwrap_or_default(),
            labels: environment.labels.clone(),
            env_vars: super::common::entries_from_map(&environment.env),
        }
    }

    pub fn image_source_value(&self) -> &str {
        match self.image_source {
            ImageSource::Image => &self.docker_ref,
            ImageSource::Dockerfile => &self.dockerfile,
        }
    }

    pub fn has_non_default_advanced(&self) -> bool {
        let defaults = Self::default();
        self.block_network != defaults.block_network
            || self.preserve != defaults.preserve
            || self.stop_on_terminal != defaults.stop_on_terminal
            || !self.auto_stop.trim().is_empty()
    }

    pub fn settings(&self) -> EnvironmentSettings {
        EnvironmentSettings {
            provider: self.provider.clone(),
            cwd: None,
            image: match self.image_source {
                ImageSource::Dockerfile => ImageSettings {
                    docker: None,
                    dockerfile: Some(DockerfileSource {
                        kind: "inline".to_owned(),
                        value: self.dockerfile.clone(),
                    }),
                },
                ImageSource::Image => ImageSettings {
                    docker: optional(&self.docker_ref),
                    dockerfile: None,
                },
            },
            resources: ResourceSettings {
                cpu: self.cpu,
                memory: self.memory.clone(),
                disk: self.disk.clone(),
            },
            network: NetworkSettings {
                mode: if self.block_network {
                    "block".to_owned()
                } else {
                    "allow_all".to_owned()
                },
                allow: Vec::new(),
            },
            lifecycle: LifecycleSettings {
                preserve: self.preserve,
                stop_on_terminal: self.stop_on_terminal,
                auto_stop: optional(self.auto_stop.trim()),
            },
            labels: self.labels.clone(),
            env: map_from_entries(&self.env_vars),
        }
    }

    pub fn create_request(&self) -> CreateEnvironmentRequest {
        CreateEnvironmentRequest {
            id: self.id.trim().to_owned(),
            settings: self.settings(),
        }
    }
}

pub fn is_environment_form_valid(values: &EnvironmentFormValues) -> bool {
    id_is_valid(&values.id) && !values.image_source_value().trim().is_empty()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceRange {
    pub min: u32,
    pub max: u32,
    pub default: u32,
}

pub const CPU_RANGE: ResourceRange = ResourceRange {
    min: 1,
    max: 8,
    default: 4,
};
pub const MEMORY_RANGE: ResourceRange = ResourceRange {
    min: 1,
    max: 16,
    default: 8,
};
pub const DISK_RANGE: ResourceRange = ResourceRange {
    min: 1,
    max: 20,
    default: 16,
};

pub fn clamp_gb(value: Option<f64>, range: ResourceRange) -> u32 {
    match value {
        Some(value) if value.is_finite() => {
            (value.round() as i64).clamp(range.min as i64, range.max as i64) as u32
        }
        _ => range.default,
    }
}

pub fn parse_gb(value: Option<&str>, range: ResourceRange) -> u32 {
    let Some(value) = value else {
        return range.default;
    };
    let value = value.trim();
    let split = value
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(value.len());
    let (amount, unit) = value.split_at(split);
    let Ok(amount) = amount.parse::<f64>() else {
        return range.default;
    };
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "g" | "gb" => 1.0,
        "gib" => 1024f64.powi(3) / 1e9,
        "b" => 1.0 / 1e9,
        "k" | "kb" => 1e-6,
        "kib" => 1024.0 / 1e9,
        "m" | "mb" => 1.0 / 1000.0,
        "mib" => 1024f64.powi(2) / 1e9,
        "t" | "tb" => 1000.0,
        "tib" => 1024f64.powi(4) / 1e9,
        _ => 1.0,
    };
    clamp_gb(Some(amount * factor), range)
}

pub fn resource_summary(environment: &Environment) -> String {
    let resources = &environment.resources;
    if resources.cpu.is_none() && resources.memory.is_none() && resources.disk.is_none() {
        return "Default resources".to_owned();
    }
    let mut parts = Vec::new();
    if let Some(cpu) = resources.cpu {
        parts.push(format!("{cpu} CPU"));
    }
    if let Some(memory) = &resources.memory {
        parts.push(memory.clone());
    }
    if let Some(disk) = &resources.disk {
        parts.push(disk.clone());
    }
    parts.join(" · ")
}

pub fn image_summary(environment: &Environment) -> String {
    if environment.image.docker.is_some() {
        return environment.image.docker.clone().unwrap_or_default();
    }
    if let Some(dockerfile) = &environment.image.dockerfile {
        return "Dockerfile (inline)".to_owned();
    }
    "No image".to_owned()
}

#[derive(Props, Clone, PartialEq)]
pub struct EnvironmentFormProps {
    pub values: EnvironmentFormValues,
    pub lock_id: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub submit_label: String,
    pub pending_label: &'static str,
    pub cancel_path: String,
    pub on_change: EventHandler<EnvironmentFormValues>,
    pub on_submit: EventHandler<EnvironmentFormValues>,
}

#[component]
pub fn EnvironmentForm(props: EnvironmentFormProps) -> Element {
    let values = props.values.clone();
    let valid = is_environment_form_valid(&values);
    let id_valid = id_is_valid(&values.id);
    let busy = props.busy;
    let on_change = props.on_change;
    let on_submit = props.on_submit;
    let submit_values = values.clone();
    let id_values = values.clone();
    let provider_values = values.clone();
    let image_source_values = values.clone();
    let image_ref_values = values.clone();
    let dockerfile_values = values.clone();
    let cpu_values = values.clone();
    let memory_values = values.clone();
    let disk_values = values.clone();
    let env_values = values.clone();
    let network_values = values.clone();
    let preserve_values = values.clone();
    let terminal_values = values.clone();
    let auto_stop_values = values.clone();
    let mut advanced_open = use_signal(|| values.has_non_default_advanced());
    rsx! {
        form {
            class: "flex flex-col gap-4",
            onsubmit: move |event| {
                event.prevent_default();
                if valid && !busy {
                    on_submit.call(submit_values.clone());
                }
            },
            InlineError { message: props.error.clone() }
            super::common::Panel { title: "General",
                div { class: "flex flex-col gap-3 px-4 py-4",
                    label { r#for: "environment-id", class: "text-sm font-medium", "Environment ID" }
                    input {
                        id: "environment-id",
                        aria_label: "Environment ID",
                        class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                        placeholder: "run-api-dev",
                        value: "{values.id}",
                        disabled: props.lock_id || props.busy,
                        readonly: props.lock_id,
                        oninput: move |event| {
                            let mut next = id_values.clone();
                            next.id = event.value();
                            on_change.call(next);
                        },
                    }
                    p { class: "text-xs text-fg-muted", "Lowercase identifier (letters, digits, hyphens). Runs select this environment by id. Cannot be changed after creation." }
                    if !id_valid && !values.id.trim().is_empty() {
                        p { role: "alert", class: "text-xs text-coral", "ID must be lowercase letters, digits, or hyphens and start with a letter or digit." }
                    }
                    span { class: "text-sm font-medium", "Provider" }
                    output {
                        id: "environment-provider",
                        aria_label: "Provider",
                        class: "w-fit rounded-md border border-line px-2 py-1 font-mono text-sm",
                        "{values.provider}"
                    }
                    label { r#for: "environment-image-source", class: "text-sm font-medium", "Image source" }
                    select {
                        id: "environment-image-source",
                        aria_label: "Image source",
                        class: "rounded-md border border-line bg-panel px-2 py-1 text-sm",
                        value: values.image_source.as_str(),
                        disabled: props.busy,
                        onchange: move |event| {
                            let mut next = image_source_values.clone();
                            next.image_source = ImageSource::parse(&event.value());
                            on_change.call(next);
                        },
                        option { value: "image", "Image reference" }
                        option { value: "dockerfile", "Dockerfile" }
                    }
                    match values.image_source {
                        ImageSource::Image => rsx! {
                            label { r#for: "environment-image", class: "text-sm font-medium", "Image reference" }
                            input {
                                id: "environment-image",
                                aria_label: "Image reference",
                                class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                                placeholder: "ubuntu:24.04",
                                value: "{values.docker_ref}",
                                disabled: props.busy,
                                oninput: move |event| {
                                    let mut next = image_ref_values.clone();
                                    next.docker_ref = event.value();
                                    on_change.call(next);
                                },
                            }
                            p { class: "text-xs text-fg-muted", "Docker image or Daytona snapshot name (e.g. run-api-v11)." }
                        },
                        ImageSource::Dockerfile => rsx! {
                            label { r#for: "environment-dockerfile", class: "text-sm font-medium", "Dockerfile" }
                            textarea {
                                id: "environment-dockerfile",
                                aria_label: "Dockerfile",
                                class: "min-h-32 rounded-md border border-line bg-transparent px-2 py-1 font-mono text-sm",
                                value: "{values.dockerfile}",
                                disabled: props.busy,
                                oninput: move |event| {
                                    let mut next = dockerfile_values.clone();
                                    next.dockerfile = event.value();
                                    on_change.call(next);
                                },
                            }
                            p { class: "text-xs text-fg-muted", "Inline Dockerfile contents. The REST API accepts inline Dockerfiles only — local paths are rejected." }
                        },
                    }
                }
            }
            super::common::Panel { title: "Resources",
                div { class: "flex flex-col gap-4 px-4 py-4",
                    ResourceSlider {
                        label: "CPU",
                        value: values.cpu.map(|cpu| clamp_gb(Some(f64::from(cpu)), CPU_RANGE) as f64).unwrap_or(CPU_RANGE.default as f64),
                        range: CPU_RANGE,
                        display: values.cpu.map(|cpu| format!("{cpu} CPU")).unwrap_or_else(|| "Provider default".to_owned()),
                        disabled: props.busy,
                        on_change: move |cpu| {
                            let mut next = cpu_values.clone();
                            next.cpu = Some(cpu);
                            on_change.call(next);
                        },
                    }
                    ResourceSlider {
                        label: "Memory",
                        value: parse_gb(values.memory.as_deref(), MEMORY_RANGE) as f64,
                        range: MEMORY_RANGE,
                        display: values.memory.as_ref().map(|memory| memory.strip_suffix("GB").map(|value| format!("{value} GB")).unwrap_or_else(|| memory.clone())).unwrap_or_else(|| "Provider default".to_owned()),
                        disabled: props.busy,
                        on_change: move |memory| {
                            let mut next = memory_values.clone();
                            next.memory = Some(format!("{memory}GB"));
                            on_change.call(next);
                        },
                    }
                    ResourceSlider {
                        label: "Disk",
                        value: parse_gb(values.disk.as_deref(), DISK_RANGE) as f64,
                        range: DISK_RANGE,
                        display: values.disk.as_ref().map(|disk| disk.strip_suffix("GB").map(|value| format!("{value} GB")).unwrap_or_else(|| disk.clone())).unwrap_or_else(|| "Provider default".to_owned()),
                        disabled: props.busy,
                        on_change: move |disk| {
                            let mut next = disk_values.clone();
                            next.disk = Some(format!("{disk}GB"));
                            on_change.call(next);
                        },
                    }
                    div {
                        label { class: "text-sm font-medium", "Environment variables" }
                        KeyValueEditor {
                            entries: values.env_vars.clone(),
                            add_label: "Add variable",
                            disabled: props.busy,
                            on_change: move |entries| {
                                let mut next = env_values.clone();
                                next.env_vars = entries;
                                on_change.call(next);
                            },
                        }
                    }
                }
            }
            super::common::Panel { title: "Advanced",
                div { class: "flex flex-col gap-3 px-4 py-4",
                    button {
                        r#type: "button",
                        class: "w-fit rounded-md border border-line px-2.5 py-1 text-sm",
                        aria_expanded: *advanced_open.read(),
                        onclick: move |_| advanced_open.toggle(),
                        "Advanced"
                    }
                    if *advanced_open.read() {
                        Toggle {
                            label: "Block all network access",
                            checked: values.block_network,
                            disabled: props.busy,
                            on_change: move |checked| {
                                let mut next = network_values.clone();
                                next.block_network = checked;
                                on_change.call(next);
                            },
                        }
                        Toggle {
                            label: "Preserve sandbox after run",
                            checked: values.preserve,
                            disabled: props.busy,
                            on_change: move |checked| {
                                let mut next = preserve_values.clone();
                                next.preserve = checked;
                                on_change.call(next);
                            },
                        }
                        Toggle {
                            label: "Stop sandbox on terminal state",
                            checked: values.stop_on_terminal,
                            disabled: props.busy,
                            on_change: move |checked| {
                                let mut next = terminal_values.clone();
                                next.stop_on_terminal = checked;
                                on_change.call(next);
                            },
                        }
                        label { r#for: "environment-auto-stop", class: "text-sm font-medium", "Auto stop" }
                        input {
                            id: "environment-auto-stop",
                            aria_label: "Auto-stop",
                            class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                            value: "{values.auto_stop}",
                            disabled: props.busy,
                            oninput: move |event| {
                                let mut next = auto_stop_values.clone();
                                next.auto_stop = event.value();
                                on_change.call(next);
                            },
                        }
                    }
                }
            }
            div { class: "px-1",
                FormFooter {
                    cancel_path: props.cancel_path.clone(),
                    submit_label: props.submit_label.clone(),
                    pending_label: props.pending_label,
                    busy: props.busy,
                    can_submit: valid,
                }
            }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
struct ResourceSliderProps {
    label: &'static str,
    value: f64,
    range: ResourceRange,
    display: String,
    disabled: bool,
    on_change: EventHandler<i32>,
}

#[component]
fn ResourceSlider(props: ResourceSliderProps) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1",
            label { r#for: "resource-{props.label}", class: "text-sm font-medium", "{props.label}: {props.display}" }
            input {
                id: "resource-{props.label}",
                r#type: "range",
                aria_label: "{props.label}",
                aria_valuetext: "{props.display}",
                min: "{props.range.min}",
                max: "{props.range.max}",
                step: "1",
                value: "{props.value}",
                disabled: props.disabled,
                        oninput: move |event| {
                    if let Ok(value) = event.value().parse::<i32>() {
                        props.on_change.call(value);
                    }
                },
            }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
struct ToggleProps {
    label: &'static str,
    checked: bool,
    disabled: bool,
    on_change: EventHandler<bool>,
}

#[component]
fn Toggle(props: ToggleProps) -> Element {
    rsx! {
        label { class: "flex items-center gap-2 text-sm",
            input {
                r#type: "checkbox",
                aria_label: "{props.label}",
                checked: props.checked,
                disabled: props.disabled,
                onchange: move |event| props.on_change.call(event.checked()),
            }
            "{props.label}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creatable_providers_exclude_local_and_disabled() {
        let providers = BTreeMap::from([
            ("local".to_owned(), true),
            ("docker".to_owned(), true),
            ("daytona".to_owned(), false),
            ("plugin".to_owned(), true),
        ]);
        assert_eq!(creatable_providers(&providers), vec!["docker", "plugin"]);
    }

    #[test]
    fn provider_fallback_matches_upstream() {
        assert_eq!(parse_creatable_provider(Some("plugin")), "plugin");
        assert_eq!(parse_creatable_provider(Some("zzz")), "zzz");
        assert_eq!(parse_creatable_provider(Some("local")), "docker");
        assert_eq!(parse_creatable_provider(Some("Bad_Provider")), "docker");
        assert_eq!(parse_creatable_provider(None), "docker");
    }

    #[test]
    fn valid_form_requires_id_and_selected_image_source() {
        let mut values = EnvironmentFormValues::default();
        assert!(!is_environment_form_valid(&values));
        values.id = "Bad_Id".into();
        values.docker_ref = "ubuntu:24.04".into();
        assert!(!is_environment_form_valid(&values));
        values.id = "run-api-dev".into();
        assert!(is_environment_form_valid(&values));
        values.image_source = ImageSource::Dockerfile;
        assert!(!is_environment_form_valid(&values));
        values.dockerfile = "FROM ubuntu".into();
        assert!(is_environment_form_valid(&values));
    }

    #[test]
    fn create_request_uses_inline_dockerfile_and_trimmed_id() {
        let values = EnvironmentFormValues {
            id: " run-api-dev ".into(),
            image_source: ImageSource::Dockerfile,
            dockerfile: "FROM ubuntu:24.04".into(),
            block_network: true,
            preserve: true,
            auto_stop: " 1h ".into(),
            env_vars: vec![KeyValueEntry {
                key: "TZ".into(),
                value: "UTC".into(),
            }],
            ..EnvironmentFormValues::default()
        };
        let request = values.create_request();
        assert_eq!(request.id, "run-api-dev");
        assert_eq!(request.settings.image.docker, None);
        assert_eq!(request.settings.image.dockerfile.unwrap().kind, "inline");
        assert_eq!(request.settings.network.mode, "block");
        assert!(request.settings.lifecycle.preserve);
        assert_eq!(request.settings.lifecycle.auto_stop.as_deref(), Some("1h"));
        assert_eq!(
            request.settings.env.get("TZ").map(String::as_str),
            Some("UTC")
        );
    }

    #[test]
    fn edit_preserves_api_labels_and_unselected_image_text() {
        let environment = Environment {
            id: "dev".into(),
            revision: "rev".into(),
            provider: "docker".into(),
            image: ImageSettings {
                docker: Some("ubuntu:24.04".into()),
                dockerfile: None,
            },
            labels: BTreeMap::from([("tier".to_owned(), "dev".to_owned())]),
            network: NetworkSettings {
                mode: "restricted".into(),
                allow: vec!["example.com".into()],
            },
            ..Environment::default()
        };
        let mut values = EnvironmentFormValues::from_environment(&environment);
        assert_eq!(values.labels.get("tier").map(String::as_str), Some("dev"));
        let settings = values.settings();
        assert_eq!(settings.labels, environment.labels);
        assert_eq!(settings.image.docker.as_deref(), Some("ubuntu:24.04"));
        assert_eq!(settings.network.mode, "allow_all");
        assert!(settings.network.allow.is_empty());
        values.cpu = Some(2);
        assert_eq!(values.settings().network.mode, "allow_all");
        values.block_network = true;
        assert_eq!(values.settings().network.mode, "block");
        values.block_network = false;
        assert_eq!(values.settings().network.mode, "allow_all");
        assert!(values.settings().network.allow.is_empty());
    }

    #[test]
    fn edit_serializes_network_like_upstream() {
        let environment = Environment {
            network: NetworkSettings {
                mode: "cidr_allow_list".into(),
                allow: vec!["10.0.0.0/8".into()],
            },
            ..Environment::default()
        };
        let mut values = EnvironmentFormValues::from_environment(&environment);
        values.memory = Some("4GB".into());
        assert_eq!(values.settings().network.mode, "allow_all");
        assert!(values.settings().network.allow.is_empty());
        assert!(!values.has_non_default_advanced());
        values.block_network = true;
        assert_eq!(values.settings().network.mode, "block");
        assert!(values.settings().network.allow.is_empty());
        assert!(values.has_non_default_advanced());
        values.block_network = false;
        assert_eq!(values.settings().network.mode, "allow_all");
        assert!(values.settings().network.allow.is_empty());
        assert!(!values.has_non_default_advanced());
    }

    #[test]
    fn cpu_supports_signed_api_values_without_wrapping() {
        let mut environment = Environment::default();
        environment.resources.cpu = Some(-1);
        let mut values = EnvironmentFormValues::from_environment(&environment);
        assert_eq!(values.cpu, Some(-1));
        assert_eq!(clamp_gb(values.cpu.map(f64::from), CPU_RANGE), 1);
        values.cpu = Some(2);
        assert_eq!(values.settings().resources.cpu, Some(2));
    }

    #[test]
    fn size_strings_project_onto_slider_ranges() {
        assert_eq!(parse_gb(Some("16GB"), DISK_RANGE), 16);
        assert_eq!(parse_gb(Some("512MiB"), MEMORY_RANGE), 1);
        assert_eq!(parse_gb(Some("64"), CPU_RANGE), 8);
        assert_eq!(parse_gb(Some("nonsense"), MEMORY_RANGE), 8);
        assert_eq!(parse_gb(None, DISK_RANGE), 16);
    }

    #[test]
    fn summaries_cover_default_and_bare_resources() {
        let mut environment = Environment::default();
        assert_eq!(resource_summary(&environment), "Default resources");
        assert_eq!(image_summary(&environment), "No image");
        environment.resources = ResourceSettings {
            cpu: Some(4),
            memory: Some("8GB".into()),
            disk: Some("16GB".into()),
        };
        environment.image.docker = Some("ubuntu:24.04".into());
        assert_eq!(resource_summary(&environment), "4 CPU · 8GB · 16GB");
        assert_eq!(image_summary(&environment), "ubuntu:24.04");
        environment.image.docker = None;
        environment.image.dockerfile = Some(DockerfileSource {
            kind: "inline".into(),
            value: "FROM ubuntu".into(),
        });
        assert_eq!(image_summary(&environment), "Dockerfile (inline)");
    }
}
