use dioxus::html::ModifiersInteraction;
use dioxus::{dioxus_core::Task, prelude::*, router::Navigator};
use serde_json::{Value, json};

use super::api::{BuilderClient, ClientError, RequestSpec, encode};
use super::common::{
    STREAM_RETRY_TEST_ID, can_use_favorites, send_blocked, sleep_ms, subscribe_stream,
    update_thread_history, visible_error,
};
use super::model::*;
use super::{AccessContext, ScreenContext};

const SKILLS_PATH: &str = "/agent-builder/skills";
const CREATE_PATH: &str = "/agent-builder/skills/create";
const AUTOSAVE_DELAY_MS: u64 = 600;
const SAVED_DISPLAY_MS: u64 = 2000;
fn skill_description(skill: &StoredSkill) -> &str {
    if skill.description.is_empty() {
        "No description"
    } else {
        &skill.description
    }
}
const EXAMPLES: [(&str, &str); 4] = [
    (
        "Code reviewer",
        "Build a skill that reviews TypeScript code for type-safety issues, missing tests, and inconsistent patterns. Leave concrete suggestions with examples.",
    ),
    (
        "Doc summarizer",
        "Build a skill that summarizes long technical documents into a one-page brief with the key points, action items, and open questions.",
    ),
    (
        "Onboarding tutor",
        "Build a skill that onboards new engineers to a codebase. Explain the architecture, point to the right docs, and answer questions in plain English with code examples.",
    ),
    (
        "Research notes",
        "Build a skill that turns messy research notes into structured findings with sources, methodology, and a tl;dr at the top.",
    ),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct SkillForm {
    name: String,
    description: String,
    instructions: String,
    visibility: String,
    files: Option<Vec<SkillFile>>,
}

impl SkillForm {
    fn from_skill(skill: &StoredSkill) -> Self {
        Self {
            name: skill.name.clone(),
            description: skill.description.clone(),
            instructions: skill.instructions.clone(),
            visibility: skill.visibility.clone().unwrap_or_else(|| "private".into()),
            files: Some(skill.files.clone()),
        }
    }

    fn update(&self) -> Option<UpdateSkillInput> {
        let files = self.files.as_deref()?;
        Some(UpdateSkillInput {
            name: Some(self.name.clone()),
            description: Some(self.description.clone()),
            instructions: Some(self.instructions.clone()),
            visibility: Some(self.visibility.clone()),
            files: patch_skill_files(files, &self.instructions),
        })
    }
}

fn patch_skill_files(files: &[SkillFile], instructions: &str) -> Option<Vec<SkillFile>> {
    let mut files = files.to_vec();
    let mut found = false;
    for node in &mut files {
        found |= patch_skill_file(node, instructions);
    }
    found.then_some(files)
}

fn clear_pending<T>(pending: &std::rc::Rc<std::cell::RefCell<Option<(u64, T)>>>, revision: u64) {
    let matches = pending
        .borrow()
        .as_ref()
        .is_some_and(|(current, _)| *current == revision);
    if matches {
        *pending.borrow_mut() = None;
    }
}

fn patch_skill_file(node: &mut SkillFile, instructions: &str) -> bool {
    let mut found = false;
    if node.r#type == "file" && node.name == "SKILL.md" {
        node.content = Some(instructions.to_owned());
        found = true;
    }
    if let Some(children) = node.children.as_deref_mut() {
        for child in children {
            found |= patch_skill_file(child, instructions);
        }
    }
    found
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SaveState {
    Idle,
    Saving,
    Saved,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SubmitKey {
    Submit,
    Newline,
    Ignored,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ChatState {
    messages: Vec<Value>,
    running: bool,
    subscribed: bool,
    error: Option<String>,
}

fn submit_key(key: &str, shift: bool, composing: bool, pending: bool) -> SubmitKey {
    if key != "Enter" || composing || pending {
        SubmitKey::Ignored
    } else if shift {
        SubmitKey::Newline
    } else {
        SubmitKey::Submit
    }
}

fn filtered_skills(skills: &[StoredSkill], query: &str) -> Vec<StoredSkill> {
    skills
        .iter()
        .filter(|skill| matches_search(&skill.name, &skill.description, query))
        .cloned()
        .collect()
}

fn skill_path(id: &str, mode: &str) -> String {
    format!("{SKILLS_PATH}/{}/{mode}", encode(id))
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for character in name.trim().chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            separator = false;
            slug.push(character);
        } else {
            separator = true;
        }
    }
    if slug.is_empty() {
        "untitled".into()
    } else {
        slug
    }
}

fn skill_structure(name: &str, instructions: &str) -> Vec<SkillFile> {
    vec![folder(
        "root",
        &slugify(name),
        vec![
            file("skill-md", "SKILL.md", Some(instructions.into())),
            file("license-md", "LICENSE.md", Some(String::new())),
            folder("references", "references", vec![]),
            folder("scripts", "scripts", vec![]),
            folder("assets", "assets", vec![]),
        ],
    )]
}
fn file(id: &str, name: &str, content: Option<String>) -> SkillFile {
    SkillFile {
        id: Some(id.into()),
        name: name.into(),
        r#type: "file".into(),
        content,
        children: None,
    }
}

fn folder(id: &str, name: &str, children: Vec<SkillFile>) -> SkillFile {
    SkillFile {
        id: Some(id.into()),
        name: name.into(),
        r#type: "folder".into(),
        content: None,
        children: (!children.is_empty()).then_some(children),
    }
}

fn suggest_copy_name(source: &str, existing: &[String]) -> String {
    let base = format!("{source}-copy");
    if !existing.iter().any(|name| name == &base) {
        return base;
    }
    for index in 2..100 {
        let candidate = format!("{source}-copy-{index}");
        if !existing.iter().any(|name| name == &candidate) {
            return candidate;
        }
    }
    base
}

fn copy_name_error(name: &str, existing: &[String]) -> Option<String> {
    let trimmed = name.trim();
    existing
        .iter()
        .any(|existing| existing == trimmed)
        .then(|| format!("You already have a skill named \"{trimmed}\"."))
}

fn registry_source(skill: &RegistrySkill) -> Option<RegistrySkill> {
    if !skill.owner.is_empty() && !skill.repo.is_empty() {
        return Some(skill.clone());
    }
    let source = skill.top_source.as_ref()?;
    if let Some(object) = source.as_object() {
        let owner = object.get("owner")?.as_str()?.to_owned();
        let repo = object.get("repo")?.as_str()?.to_owned();
        let path = object
            .get("path")
            .or_else(|| object.get("skillPath"))
            .and_then(Value::as_str)
            .unwrap_or(&skill.name)
            .to_owned();
        return Some(RegistrySkill {
            owner,
            repo,
            path,
            ..skill.clone()
        });
    }
    let source = source.as_str()?.trim();
    let without_scheme = source
        .strip_prefix("https://")
        .or_else(|| source.strip_prefix("http://"))
        .unwrap_or(source);
    let cleaned = without_scheme
        .strip_prefix("github.com/")
        .unwrap_or(without_scheme);
    let parts = cleaned
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.len() < 2 {
        return None;
    }
    let path = if parts.len() > 2 {
        parts[2..].join("/")
    } else {
        skill.name.clone()
    };
    Some(RegistrySkill {
        owner: parts[0].into(),
        repo: parts[1].into(),
        path,
        ..skill.clone()
    })
}

fn skill_subscribe_input(access: &AccessContext, id: &str) -> SubscribeInput {
    SubscribeInput {
        resource_id: access.user_id.clone().unwrap_or_else(|| id.to_owned()),
        thread_id: format!("skill-builder-{id}"),
        with_run_status: true,
        with_initial_history: true,
    }
}

fn skill_send_input(access: &AccessContext, id: &str, message: String) -> SendMessageInput {
    SendMessageInput {
        resource_id: access
            .user_id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| id.to_owned()),
        thread_id: format!("skill-builder-{id}"),
        message,
        if_idle: json!({"streamOptions": {"requestContext": {}, "clientTools": {}}}),
    }
}

fn skill_abort_input(access: &AccessContext, id: &str) -> AbortThreadInput {
    AbortThreadInput {
        resource_id: access.user_id.clone().unwrap_or_else(|| id.to_owned()),
        thread_id: format!("skill-builder-{id}"),
        clear_pending_signals: true,
    }
}

fn apply_skill_stream(chat: &mut ChatState, events: &[super::StreamEvent]) {
    for event in events {
        let super::StreamEvent::Data(chunk) = event else {
            continue;
        };
        match chunk.get("type").and_then(Value::as_str) {
            Some("thread-history") => {
                if let Some(payload) = chunk.get("payload") {
                    update_thread_history(&mut chat.messages, payload);
                    chat.running = payload.get("activeRunId").and_then(Value::as_str).is_some();
                }
            }
            Some("thread-run-status") => {
                chat.running = chunk
                    .get("payload")
                    .and_then(|payload| payload.get("status"))
                    .and_then(Value::as_str)
                    == Some("suspended");
            }
            Some("text-delta" | "text") => {
                let (id, text) = super::common::text_delta(chunk);
                super::common::append_assistant_text(&mut chat.messages, id, text);
            }
            Some("finish" | "error") => chat.running = false,
            _ => {}
        }
    }
}

fn message_text(message: &Value) -> String {
    super::common::message_text(message)
}

fn message_role(message: &Value) -> &str {
    message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("assistant")
}

fn restore_draft(chat: &mut ChatState, draft: &mut String, message: String) {
    if let Some(index) = chat
        .messages
        .iter()
        .rposition(|item| message_role(item) == "user" && message_text(item) == message)
    {
        chat.messages.remove(index);
    }
    if draft.is_empty() {
        *draft = message;
    }
}

#[component]
fn EnabledRegistryButton(
    mut registry: Signal<Option<Registry>>,
    enabled_registry: Option<Registry>,
) -> Element {
    rsx! {
        button { r#type: "button", onclick: move |_| registry.set(enabled_registry.clone()), "Browse registry" }
    }
}

fn copy_body(source: &StoredSkill, id: String, name: String) -> Value {
    let mut origin = json!({
        "type": "library-copy",
        "sourceSkillId": source.id,
        "sourceSkillName": source.name,
    });
    if let Some(author_id) = source.author_id.as_deref().filter(|id| !id.is_empty()) {
        origin["sourceAuthorId"] = Value::String(author_id.to_owned());
    }
    let metadata = source
        .metadata
        .as_ref()
        .and_then(Value::as_object)
        .map(|metadata| {
            let mut metadata = metadata.clone();
            metadata.insert("origin".into(), origin.clone());
            Value::Object(metadata)
        })
        .unwrap_or_else(|| json!({"origin": origin}));
    json!({
        "id": id,
        "name": name,
        "description": source.description,
        "visibility": "private",
        "instructions": source.instructions,
        "files": source.files,
        "metadata": metadata,
    })
}

fn new_id() -> Result<String, ClientError> {
    web_sys::window()
        .and_then(|window| window.crypto().ok())
        .map(|crypto| crypto.random_uuid())
        .ok_or_else(|| ClientError::new(None, "A secure random id is unavailable."))
}

fn navigate(navigator: &Navigator, path: String) {
    if let Some(external) = navigator.push(path) {
        tracing::warn!(?external, "Expected local route");
    }
}

fn replace(navigator: &Navigator, path: &str) {
    if let Some(external) = navigator.replace(path) {
        tracing::warn!(?external, "Expected local route");
    }
}

fn default_visibility(access: &AccessContext) -> String {
    if access.auth_enabled {
        "private".into()
    } else {
        "public".into()
    }
}

fn owned(skill: &StoredSkill, access: &AccessContext) -> bool {
    skill
        .author_id
        .as_deref()
        .is_none_or(|author| access.user_id.as_deref() == Some(author))
}

fn origin_label(skill: &StoredSkill) -> Option<&'static str> {
    let origin = skill.metadata.as_ref()?.get("origin")?;
    match origin.get("type")?.as_str()? {
        "library-copy" => Some("copied"),
        "skills-sh" => Some("skills.sh"),
        _ => Some("imported"),
    }
}

#[component]
fn ErrorRetry(message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "builder-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
fn Loading() -> Element {
    rsx! { p { class: "builder-loading", role: "status", "Loading…" } }
}

#[component]
fn RedirectTo(path: String) -> Element {
    let navigator = use_navigator();
    use_effect(move || replace(&navigator, &path));
    rsx! { p { role: "status", "Opening Agent Builder…" } }
}

#[component]
fn RedirectToSkills() -> Element {
    rsx! { RedirectTo { path: SKILLS_PATH } }
}

pub fn skills_list(client: BuilderClient, context: ScreenContext) -> Element {
    rsx! { SkillsList { client, context } }
}

#[component]
fn SkillsList(client: BuilderClient, context: ScreenContext) -> Element {
    let deleted = context.first("deleted").map(|_| "Skill deleted".to_owned());
    let access = context.access.clone();
    let mut search = use_signal(String::new);
    let mut registry = use_signal(|| None::<Registry>);
    let mut notice = use_signal(move || deleted);
    let mut collision = use_signal(|| None::<String>);
    let mut favorite_error = use_signal(|| None::<String>);
    let load_access = access.clone();
    let load_client = client.clone();
    let mut skills = use_resource(move || {
        let client = load_client.clone();
        let access = load_access.clone();
        async move {
            client
                .list_skills(SkillFilters {
                    author_id: access.user_id.clone(),
                    ..Default::default()
                })
                .await
        }
    });
    let registry_access = access.clone();
    let registry_client = client.clone();
    let mut registries = use_resource(move || {
        let client = registry_client.clone();
        let access = registry_access.clone();
        async move {
            if access.can_write_skills {
                client.registries().await
            } else {
                Ok(vec![])
            }
        }
    });
    let enabled_registry = match &*registries.read() {
        Some(Ok(items)) => items.iter().find(|registry| registry.enabled).cloned(),
        _ => None,
    };
    let can_browse = access.can_write_skills && enabled_registry.is_some();
    let loaded = skills.read();
    let body = if skills.state()() == UseResourceState::Pending {
        rsx! { Loading {} }
    } else {
        match &*loaded {
            None => rsx! { Loading {} },
            Some(Err(error)) => {
                let message = if error.status == Some(401) {
                    "Your session has expired. Sign in again.".to_owned()
                } else if error.status == Some(403) {
                    "You do not have permission to view skills.".to_owned()
                } else {
                    format!("Failed to load skills: {}", visible_error(error))
                };
                rsx! { ErrorRetry { message, on_retry: move |_| skills.restart() } }
            }
            Some(Ok(items)) if items.is_empty() => rsx! {
                section { class: "builder-empty",
                    h2 { "No skills yet" }
                    p { "Create your first skill to give agents new capabilities." }
                    if access.can_write_skills {
                        Link { to: CREATE_PATH, "New skill" }
                        if can_browse {
                            EnabledRegistryButton { registry, enabled_registry: enabled_registry.clone() }
                        }
                    }
                }
            },
            Some(Ok(items)) => {
                let filtered = filtered_skills(items, &search());
                if filtered.is_empty() {
                    rsx! { section { class: "builder-empty", h2 { "No skills match your search" }, p { "Try a different name or description." } } }
                } else {
                    rsx! {
                        ul { class: "skill-list", aria_label: "Skills",
                            for skill in filtered {
                                li { key: "{skill.id}", class: "skill-row",
                                    Link { to: skill_path(&skill.id, "edit"), class: "skill-row-link",
                                        strong { "{skill.name}" }
                                        if skill.visibility.as_deref() == Some("private") {
                                            span { aria_label: "Private skill", title: "Only visible to you", "data-testid": "skill-builder-private-visibility-icon", "Private" }
                                        }
                                        if let Some(origin) = origin_label(&skill) {
                                            span { "data-testid": "skill-builder-origin-badge", "{origin}" }
                                        }
                                        span { "{skill_description(&skill)}" }
                                    }
                                    if access.can_use_favorites && can_use_favorites(&access) {
                                        if access.auth_enabled && !access.authenticated {
                                            span { role: "status", "Sign in to star this skill" }
                                        } else {
                                            button {
                                                r#type: "button",
                                                aria_label: if skill.is_favorited { "Unstar skill" } else { "Star skill" },
                                                aria_pressed: skill.is_favorited.to_string(),
                                                onclick: {
                                                    let client = client.clone();
                                                    let id = skill.id.clone();
                                                    let next = !skill.is_favorited;
                                                    move |_| {
                                                        favorite_error.set(None);
                                                        let client = client.clone();
                                                        let id = id.clone();
                                                        spawn(async move {
                                                            match client.set_skill_favorite(&id, next).await {
                                                                Ok(_) => skills.restart(),
                                                                Err(error) => favorite_error.set(Some(visible_error(&error))),
                                                            }
                                                        });
                                                    }
                                                },
                                                if skill.is_favorited { "Unstar" } else { "Star" }
                                                " "
                                                span { "{skill.favorite_count.unwrap_or(0)}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    let has_skills = skills.state()() != UseResourceState::Pending
        && matches!(&*skills.read(), Some(Ok(items)) if !items.is_empty());
    rsx! {
        main { class: "skills-page",
            header {
                h1 { "My skills" }
                p { "Skills you've created." }
                if has_skills && access.can_write_skills {
                    if can_browse {
                        EnabledRegistryButton { registry, enabled_registry: enabled_registry.clone() }
                    }
                    Link { to: CREATE_PATH, "New skill" }
                }
            }
            if has_skills {
                label { r#for: "skill-search", "Search skills" }
                input { id: "skill-search", r#type: "search", placeholder: "Search by name or description", value: "{search}", oninput: move |event| search.set(event.value()) }
            }
            if let Some(message) = notice() {
                p { role: "status", "{message}" }
            }
            if let Some(id) = collision() {
                div { role: "alert",
                    p { "This skill is already in your library." }
                    Link { to: skill_path(&id, "edit"), "Open existing" }
                }
            }
            {body}
            if let Some(message) = favorite_error() {
                ErrorRetry { message: format!("Failed to update favorite: {message}"), on_retry: move |_| skills.restart() }
            }
            if let Some(error) = match &*registries.read() { Some(Err(error)) if access.can_write_skills => Some(error.clone()), _ => None } {
                ErrorRetry { message: format!("Failed to load registries: {}", visible_error(&error)), on_retry: move |_| registries.restart() }
            }
            if let Some(current) = registry() {
                RegistryDialog {
                    client: client.clone(),
                    registry: current,
                    installed_names: match &*skills.read() { Some(Ok(items)) => items.iter().map(|skill| skill.name.clone()).collect(), _ => vec![] },
                    visibility: default_visibility(&access),
                    on_close: EventHandler::new(move |_| {
                        registry.set(None);
                        collision.set(None);
                    }),
                    on_installed: EventHandler::new(move |name: String| {
                        notice.set(Some(format!("Imported \"{name}\"")));
                        registry.set(None);
                        skills.restart();
                    }),
                    on_collision: EventHandler::new(move |name: String| {
                        let id = match &*skills.peek() {
                            Some(Ok(items)) => items.iter().find(|skill| skill.name == name).map(|skill| skill.id.clone()),
                            _ => None,
                        };
                        if let Some(id) = id { collision.set(Some(id)); }
                    }),
                }
            }
        }
    }
}

pub fn create_skill(client: BuilderClient, context: ScreenContext) -> Element {
    rsx! { CreateSkill { client, context } }
}

#[component]
fn CreateSkill(client: BuilderClient, context: ScreenContext) -> Element {
    let access = context.access.clone();
    if !access.can_write_skills {
        return rsx! { RedirectToSkills {} };
    }
    let navigator = use_navigator();
    let mut draft = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut creating = use_signal(|| false);
    let create = use_callback({
        let client = client.clone();
        let navigator = navigator.clone();
        let visibility = default_visibility(&access);
        move |()| {
            let message = draft.peek().trim().to_owned();
            if message.is_empty() || creating() {
                return;
            }
            creating.set(true);
            error.set(None);
            let client = client.clone();
            let navigator = navigator.clone();
            let visibility = visibility.clone();
            spawn(async move {
                let id = match new_id() {
                    Ok(id) => id,
                    Err(client_error) => {
                        error.set(Some(visible_error(&client_error)));
                        creating.set(false);
                        return;
                    }
                };
                let input = CreateSkillInput {
                    id: id.clone(),
                    name: String::new(),
                    description: String::new(),
                    instructions: String::new(),
                    visibility,
                    files: vec![],
                };
                match client.create_skill(input).await {
                    Ok(_) => navigate(
                        &navigator,
                        format!(
                            "{}?userMessage={}",
                            skill_path(&id, "edit"),
                            encode(&message)
                        ),
                    ),
                    Err(client_error) => {
                        error.set(Some(format!(
                            "Failed to create skill: {}",
                            visible_error(&client_error)
                        )));
                        creating.set(false);
                    }
                }
            });
        }
    });
    rsx! {
        main { class: "builder-create-skill",
            h1 { "What should your skill do?" }
            p { "Describe a task in plain English. Your agent will help you turn it into a reusable skill." }
            form {
                onsubmit: move |event| { event.prevent_default(); create.call(()); },
                label { class: "sr-only", r#for: "new-skill-prompt", "Describe your skill" }
                textarea {
                    id: "new-skill-prompt",
                    "data-testid": "new-skill-prompt",
                    placeholder: "e.g. Summarize long articles into clear, concise bullet points…",
                    value: "{draft}",
                    disabled: creating(),
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event: Event<KeyboardData>| {
                        if submit_key(&event.key().to_string(), event.modifiers().shift(), event.is_composing(), creating()) == SubmitKey::Submit {
                            event.prevent_default();
                            create.call(());
                        }
                    },
                }
                button { r#type: "submit", "data-testid": "new-skill-submit", disabled: creating() || draft().trim().is_empty(), if creating() { "Creating…" } else { "Create skill" } }
            }
            if let Some(message) = error() {
                ErrorRetry { message, on_retry: EventHandler::new(move |_| create.call(())) }
            }
            section { aria_label: "Skill examples",
                h2 { "Or start with an example" }
                ul {
                    for (label, message) in EXAMPLES {
                        li { key: "{label}",
                            button { r#type: "button", disabled: creating(), onclick: move |_| { draft.set(message.into()); create.call(()); }, "{label}" }
                        }
                    }
                }
            }
        }
    }
}

pub fn edit_skill(client: BuilderClient, context: ScreenContext) -> Element {
    let key = context.id.clone().unwrap_or_default();
    rsx! {
        for id in [key] {
            EditSkill { key: "{id}", client: client.clone(), context: context.clone() }
        }
    }
}

#[component]
fn EditSkill(client: BuilderClient, context: ScreenContext) -> Element {
    let Some(id) = context.id.clone() else {
        return rsx! { RedirectToSkills {} };
    };
    let navigator = use_navigator();
    let access = context.access.clone();
    let starter = context.first("userMessage").map(str::to_owned);
    let load_id = id.clone();
    let load_client = client.clone();
    let mut loaded = use_resource(move || {
        let client = load_client.clone();
        let id = load_id.clone();
        async move { client.get_skill(&id).await }
    });
    let mut form = use_signal(SkillForm::default);
    let mut loaded_id = use_signal(|| None::<String>);
    let mut revision = use_signal(|| 0_u64);
    let mut save_state = use_signal(|| SaveState::Idle);
    let mut save_error = use_signal(|| None::<String>);
    let mut saved_revision = use_signal(|| 0_u64);
    let mut chat = use_signal(ChatState::default);
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut chat_retry = use_signal(|| 0_u64);
    let subscription_task = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<Task>)));
    let mut starter_pending = use_signal(|| {
        starter
            .as_ref()
            .is_some_and(|message| !message.trim().is_empty())
    });
    let mut delete_open = use_signal(|| false);
    let mut deleting = use_signal(|| false);
    let mut action_error = use_signal(|| None::<String>);
    let mut visibility_open = use_signal(|| false);
    let mut visibility_next = use_signal(String::new);
    let mut visibility_pending = use_signal(|| false);

    use_effect(move || {
        if let Some(Ok(Some(skill))) = &*loaded.read() {
            if loaded_id.peek().as_deref() != Some(skill.id.as_str()) {
                form.set(SkillForm::from_skill(skill));
                loaded_id.set(Some(skill.id.clone()));
                revision.set(0);
            }
        }
    });

    let autosave_client = client.clone();
    let autosave_id = id.clone();
    let autosave_project = client.project_id().to_owned();
    let pending_save =
        use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<(u64, UpdateSkillInput)>)));
    let autosave_pending = pending_save.clone();
    let selected_project = try_consume_context::<crate::screens::SelectedProject>();
    use_effect(move || {
        let current = revision();
        let ready = loaded_id();
        if current == 0 || ready.is_none() {
            return;
        }
        let snapshot = form();
        let Some(input) = snapshot.update() else {
            save_state.set(SaveState::Failed);
            save_error.set(Some(
                "Skill files are not loaded. Reload before saving.".into(),
            ));
            return;
        };
        let client = autosave_client.clone();
        let id = autosave_id.clone();
        let project_id = autosave_project.clone();
        let pending = autosave_pending.clone();
        *pending.borrow_mut() = Some((current, input.clone()));
        spawn(async move {
            save_state.set(SaveState::Saving);
            save_error.set(None);
            sleep_ms(AUTOSAVE_DELAY_MS).await;
            if *revision.peek() != current
                || !super::common::project_is_current(selected_project, &project_id)
            {
                return;
            }
            match client.update_skill(&id, input).await {
                Ok(_) if *revision.peek() == current => {
                    clear_pending(&pending, current);
                    save_state.set(SaveState::Saved);
                    saved_revision += 1;
                }
                Ok(_) => {}
                Err(error) if *revision.peek() == current => {
                    save_state.set(SaveState::Failed);
                    save_error.set(Some(visible_error(&error)));
                }
                Err(_) => {}
            }
        });
    });

    use_drop({
        let client = client.clone();
        let id = id.clone();
        let pending = pending_save.clone();
        move || {
            if let Some((_, input)) = pending.borrow_mut().take() {
                dioxus::core::spawn_forever(async move {
                    if let Err(error) = client.update_skill(&id, input).await {
                        tracing::warn!(?error, "Could not save skill edits on leave");
                    }
                });
            }
        }
    });

    use_effect(move || {
        if save_state() != SaveState::Saved {
            return;
        }
        let current = saved_revision();
        spawn(async move {
            sleep_ms(SAVED_DISPLAY_MS).await;
            if *saved_revision.peek() == current && *save_state.peek() == SaveState::Saved {
                save_state.set(SaveState::Idle);
            }
        });
    });

    let chat_client = client.clone();
    let chat_access = access.clone();
    let chat_id = id.clone();
    let chat_project = client.project_id().to_owned();
    let subscription = subscription_task.clone();
    use_effect(move || {
        chat_retry();
        chat.write().subscribed = false;
        chat.write().error = None;
        let client = chat_client.clone();
        let access = chat_access.clone();
        let id = chat_id.clone();
        let project_id = chat_project.clone();
        if let Some(task) = subscription.borrow_mut().take() {
            task.cancel();
        }
        let task = spawn(async move {
            let event_project = project_id.clone();
            let error = subscribe_stream(
                client,
                "builder-agent".into(),
                skill_subscribe_input(&access, &id),
                move |event| {
                    if !super::common::project_is_current(selected_project, &event_project) {
                        return;
                    }
                    if matches!(&event, super::StreamEvent::Data(_)) {
                        chat.write().subscribed = true;
                    }
                    apply_skill_stream(&mut chat.write(), std::slice::from_ref(&event));
                },
            )
            .await;
            if !super::common::project_is_current(selected_project, &project_id) {
                return;
            }
            chat.write().running = false;
            chat.write().subscribed = false;
            chat.write().error = Some(visible_error(&error));
        });
        subscription.borrow_mut().replace(task);
    });

    let send = use_callback({
        let client = client.clone();
        let access = access.clone();
        let id = id.clone();
        move |text: String| {
            let message = text.trim().to_owned();
            if send_blocked(&message, *sending.peek(), chat.peek().subscribed) {
                return;
            }
            sending.set(true);
            chat.write().error = None;
            chat.write()
                .messages
                .push(json!({"role": "user", "content": message.clone()}));
            let input = skill_send_input(&access, &id, message.clone());
            let client = client.clone();
            spawn(async move {
                match client.send_message("builder-agent", input).await {
                    Ok(response) if response.accepted => {
                        chat.write().running = true;
                        if draft.peek().as_str() == message {
                            draft.set(String::new());
                        }
                    }
                    Ok(response) => {
                        chat.write().error =
                            Some(response.error.or(response.reason).unwrap_or_else(|| {
                                "The builder did not accept the message.".into()
                            }));
                        restore_draft(&mut chat.write(), &mut draft.write(), message);
                    }
                    Err(error) => {
                        chat.write().error = Some(visible_error(&error));
                        restore_draft(&mut chat.write(), &mut draft.write(), message);
                    }
                }
                sending.set(false);
            });
        }
    });

    use_effect(move || {
        let Some(message) = starter.clone() else {
            return;
        };
        if !starter_pending() || !chat().subscribed || sending() || !draft().is_empty() {
            return;
        }
        if !chat().messages.is_empty() {
            starter_pending.set(false);
            return;
        }
        starter_pending.set(false);
        send.call(message);
    });

    let save_pending = pending_save.clone();
    let delete_pending = save_pending.clone();
    let save = use_callback({
        let client = client.clone();
        let id = id.clone();
        move |()| {
            let snapshot = form.peek().clone();
            let Some(input) = snapshot.update() else {
                save_state.set(SaveState::Failed);
                save_error.set(Some(
                    "Skill files are not loaded. Reload before saving.".into(),
                ));
                return;
            };
            let current = *revision.peek();
            save_state.set(SaveState::Saving);
            save_error.set(None);
            let client = client.clone();
            let id = id.clone();
            let pending = save_pending.clone();
            *pending.borrow_mut() = Some((current, input.clone()));
            spawn(async move {
                match client.update_skill(&id, input).await {
                    Ok(_) => {
                        clear_pending(&pending, current);
                        save_state.set(SaveState::Saved);
                        saved_revision += 1;
                    }
                    Err(error) => {
                        save_state.set(SaveState::Failed);
                        save_error.set(Some(visible_error(&error)));
                    }
                }
            });
        }
    });

    let abort = use_callback({
        let client = client.clone();
        let access = access.clone();
        let id = id.clone();
        move |()| {
            let input = skill_abort_input(&access, &id);
            let client = client.clone();
            chat.write().error = None;
            spawn(async move {
                match client.abort_thread("builder-agent", input).await {
                    Ok(response)
                        if response.aborted || response.reason.as_deref() == Some("finished") =>
                    {
                        chat.write().running = false
                    }
                    Ok(_) => {
                        chat.write().error = Some("The builder run could not be stopped.".into())
                    }
                    Err(error) if matches!(error.status, Some(404 | 501)) => {
                        chat.write().running = false
                    }
                    Err(error) => chat.write().error = Some(visible_error(&error)),
                }
            });
        }
    });

    if loaded.state()() == UseResourceState::Pending {
        return rsx! { main { Loading {} } };
    }

    match &*loaded.read() {
        None => return rsx! { main { Loading {} } },
        Some(Err(error)) => {
            return rsx! { main { ErrorRetry { message: format!("Failed to load skill: {}", visible_error(error)), on_retry: move |_| loaded.restart() } } };
        }
        Some(Ok(None)) => return rsx! { RedirectToSkills {} },
        Some(Ok(Some(skill))) => {
            if !access.can_write_skills || !owned(skill, &access) {
                return rsx! { RedirectTo { path: skill_path(&id, "view") } };
            }
        }
    }

    let current_form = form();
    let current_chat = chat();
    let delete = use_callback({
        let client = client.clone();
        let id = id.clone();
        let navigator = navigator.clone();
        move |()| {
            if deleting() {
                return;
            }
            deleting.set(true);
            action_error.set(None);
            let client = client.clone();
            let id = id.clone();
            let navigator = navigator.clone();
            let pending = delete_pending.clone();
            spawn(async move {
                match client.delete_skill(&id).await {
                    Ok(_) => {
                        pending.borrow_mut().take();
                        navigate(&navigator, format!("{SKILLS_PATH}?deleted=1"));
                    }
                    Err(error) => action_error.set(Some(format!(
                        "Failed to delete skill: {}",
                        visible_error(&error)
                    ))),
                }
                deleting.set(false);
            });
        }
    });
    let change_visibility = use_callback({
        let client = client.clone();
        let id = id.clone();
        move |()| {
            if visibility_pending() {
                return;
            }
            let next = visibility_next.peek().clone();
            visibility_pending.set(true);
            action_error.set(None);
            let client = client.clone();
            let id = id.clone();
            spawn(async move {
                let input = UpdateSkillInput {
                    visibility: Some(next.clone()),
                    ..Default::default()
                };
                match client.update_skill(&id, input).await {
                    Ok(_) => {
                        form.write().visibility = next;
                        revision += 1;
                        visibility_open.set(false);
                    }
                    Err(error) => action_error.set(Some(format!(
                        "Failed to change visibility: {}",
                        visible_error(&error)
                    ))),
                }
                visibility_pending.set(false);
            });
        }
    });
    rsx! {
        main { class: "edit-skill-page",
            nav { aria_label: "Skill navigation",
                Link { to: SKILLS_PATH, "Skill list" }
                span { "{current_form.name}" }
                button { r#type: "button", aria_label: "Switch to View mode", onclick: move |_| navigate(&navigator, skill_path(&id, "view")), "View" }
            }
            section { class: "autosave", aria_live: "polite",
                match save_state() {
                    SaveState::Saving => rsx! { span { "data-testid": "skill-builder-autosave-saving", "Saving…" } },
                    SaveState::Saved => rsx! { span { "data-testid": "skill-builder-autosave-saved", "Saved" } },
                    SaveState::Failed => rsx! {
                        span { "data-testid": "skill-builder-autosave-error", "Failed to save" }
                        if let Some(message) = save_error() { span { role: "alert", "{message}" } }
                        button { r#type: "button", "data-testid": "skill-builder-autosave-retry", onclick: move |_| save.call(()), "Retry" }
                    },
                    SaveState::Idle => rsx! {},
                }
            }
            div { class: "skill-workspace",
                section { class: "builder-chat", aria_label: "Builder chat",
                    div { class: "chat-messages", aria_live: "polite",
                        for (index, message) in current_chat.messages.iter().enumerate() {
                            div { key: "{index}", class: "chat-message", "data-role": message_role(message), "{message_text(message)}" }
                        }
                    }
                    if let Some(message) = &current_chat.error {
                        if current_chat.subscribed {
                            ErrorRetry { message: message.clone(), on_retry: move |_| {
                                chat.write().error = None;
                                send.call(draft.peek().clone());
                            } }
                        } else {
                            div { "data-testid": STREAM_RETRY_TEST_ID,
                                ErrorRetry { message: message.clone(), on_retry: move |_| chat_retry += 1 }
                            }
                        }
                    }
                    form {
                        onsubmit: move |event: FormEvent| { event.prevent_default(); send.call(draft.peek().clone()); },
                        textarea {
                            aria_label: "Tell the builder what to change",
                            placeholder: "Tell the builder what to change",
                            value: "{draft}",
                            oninput: move |event| draft.set(event.value()),
                            onkeydown: move |event: Event<KeyboardData>| {
                                if submit_key(&event.key().to_string(), event.modifiers().shift(), event.is_composing(), sending()) == SubmitKey::Submit {
                                    event.prevent_default();
                                    send.call(draft.peek().clone());
                                }
                            },
                        }
                        button { r#type: "submit", disabled: sending() || !current_chat.subscribed || draft.read().trim().is_empty(), "Send" }
                        if current_chat.running { button { r#type: "button", onclick: move |_| abort.call(()), "Stop" } }
                    }
                }
                section { class: "skill-profile", aria_label: "Skill profile",
                    label { r#for: "skill-name", "Skill name" }
                    input { id: "skill-name", aria_label: "Skill name", placeholder: "Untitled skill", value: "{current_form.name}", oninput: move |event| { form.write().name = event.value(); revision += 1; save_state.set(SaveState::Idle); } }
                    label { r#for: "skill-description", "Description" }
                    textarea { id: "skill-description", aria_label: "Description", placeholder: "What is this skill for?", value: "{current_form.description}", oninput: move |event| { form.write().description = event.value(); revision += 1; save_state.set(SaveState::Idle); } }
                    label { r#for: "skill-instructions", "Instructions" }
                    textarea { id: "skill-instructions", value: "{current_form.instructions}", oninput: move |event| { form.write().instructions = event.value(); revision += 1; save_state.set(SaveState::Idle); } }
                    if access.auth_enabled {
                        span { "Visibility: {current_form.visibility}" }
                        button { r#type: "button", aria_label: "Change visibility", onclick: move |_| { visibility_next.set(if current_form.visibility == "private" { "public".into() } else { "private".into() }); visibility_open.set(true); }, "Change visibility" }
                    }
                    button { r#type: "button", "data-testid": "skill-builder-delete-skill", onclick: move |_| delete_open.set(true), "Delete skill" }
                }
            }
            if delete_open() {
                crate::ui::Dialog {
                    title: "Delete skill?".to_owned(),
                    alert: true,
                    dismissible: !deleting(),
                    on_close: move |()| {
                        if !deleting() {
                            delete_open.set(false);
                            action_error.set(None);
                        }
                    },
                    div { "data-testid": "skill-builder-delete-skill-dialog",
                        p { "This permanently deletes \"{current_form.name}\" and removes its conversation history. This cannot be undone." }
                        if let Some(message) = action_error() {
                            ErrorRetry { message, on_retry: EventHandler::new(move |_| delete.call(())) }
                        }
                        button { r#type: "button", disabled: deleting(), onclick: move |_| { if !deleting() { delete_open.set(false); action_error.set(None); } }, "Cancel" }
                        button { r#type: "button", "data-testid": "skill-builder-delete-skill-confirm", disabled: deleting(), onclick: move |_| delete.call(()), if deleting() { "Deleting…" } else { "Delete" } }
                    }
                }
            }
            if visibility_open() {
                crate::ui::Dialog {
                    title: "Change visibility?".to_owned(),
                    alert: true,
                    dismissible: !visibility_pending(),
                    on_close: move |()| {
                        if !visibility_pending() {
                            visibility_open.set(false);
                            action_error.set(None);
                        }
                    },
                    div { "data-testid": "skill-builder-visibility-dialog",
                        p { "Make this skill {visibility_next}?" }
                        if let Some(message) = action_error() {
                            ErrorRetry { message, on_retry: EventHandler::new(move |_| change_visibility.call(())) }
                        }
                        button { r#type: "button", disabled: visibility_pending(), onclick: move |_| { if !visibility_pending() { visibility_open.set(false); action_error.set(None); } }, "Cancel" }
                        button { r#type: "button", "data-testid": "skill-builder-visibility-confirm", disabled: visibility_pending(), onclick: move |_| change_visibility.call(()), "Confirm" }
                    }
                }
            }
        }
    }
}

pub fn view_skill(client: BuilderClient, context: ScreenContext) -> Element {
    let key = context.id.clone().unwrap_or_default();
    rsx! {
        for id in [key] {
            ViewSkill { key: "{id}", client: client.clone(), context: context.clone() }
        }
    }
}

#[component]
fn ViewSkill(client: BuilderClient, context: ScreenContext) -> Element {
    let Some(id) = context.id.clone() else {
        return rsx! { RedirectToSkills {} };
    };
    let navigator = use_navigator();
    let access = context.access.clone();
    let load_id = id.clone();
    let load_client = client.clone();
    let mut loaded = use_resource(move || {
        let client = load_client.clone();
        let id = load_id.clone();
        async move { client.get_skill(&id).await }
    });
    let list_access = access.clone();
    let list_client = client.clone();
    let mut own_skills = use_resource(move || {
        let client = list_client.clone();
        let access = list_access.clone();
        async move {
            if access.auth_enabled && !access.authenticated {
                return Ok(vec![]);
            }
            client
                .list_skills(SkillFilters {
                    author_id: access.user_id.clone(),
                    ..Default::default()
                })
                .await
        }
    });
    let mut copy_open = use_signal(|| false);
    let mut copy_name = use_signal(String::new);
    let mut copying = use_signal(|| false);
    let mut copy_error = use_signal(|| None::<String>);
    let mut favorite_error = use_signal(|| None::<String>);

    if loaded.state()() == UseResourceState::Pending {
        return rsx! { main { Loading {} } };
    }

    let skill = match &*loaded.read() {
        None => return rsx! { main { Loading {} } },
        Some(Err(error)) => {
            return rsx! { main { ErrorRetry { message: format!("Failed to load skill: {}", visible_error(error)), on_retry: move |_| loaded.restart() } } };
        }
        Some(Ok(None)) => return rsx! { RedirectToSkills {} },
        Some(Ok(Some(skill))) => skill.clone(),
    };
    let existing_names = match &*own_skills.read() {
        Some(Ok(items)) => items
            .iter()
            .map(|skill| skill.name.clone())
            .collect::<Vec<_>>(),
        _ => vec![],
    };
    let copy_existing_names = existing_names.clone();
    let copy = use_callback({
        let client = client.clone();
        let navigator = navigator.clone();
        let source = skill.clone();
        move |()| {
            let name = copy_name.peek().trim().to_owned();
            if copying()
                || name.is_empty()
                || copy_existing_names.iter().any(|existing| existing == &name)
            {
                return;
            }
            copying.set(true);
            copy_error.set(None);
            let client = client.clone();
            let navigator = navigator.clone();
            let source = source.clone();
            spawn(async move {
                let id = match new_id() {
                    Ok(id) => id,
                    Err(error) => {
                        copy_error.set(Some(visible_error(&error)));
                        copying.set(false);
                        return;
                    }
                };
                let result: Result<StoredSkill, ClientError> = client
                    .send(RequestSpec::json(
                        "POST",
                        SKILLS,
                        copy_body(&source, id.clone(), name),
                    ))
                    .await;
                match result {
                    Ok(_) => navigate(&navigator, skill_path(&id, "edit")),
                    Err(error) => copy_error.set(Some(format!(
                        "Failed to copy skill: {}",
                        visible_error(&error)
                    ))),
                }
                copying.set(false);
            });
        }
    });
    let favorite_skill = skill.clone();
    let mut favorite_loaded = loaded;
    let favorite = use_callback({
        let client = client.clone();
        let id = id.clone();
        move |()| {
            let next = !favorite_skill.is_favorited;
            favorite_error.set(None);
            let client = client.clone();
            let id = id.clone();
            spawn(async move {
                match client.set_skill_favorite(&id, next).await {
                    Ok(_) => favorite_loaded.restart(),
                    Err(error) => favorite_error.set(Some(visible_error(&error))),
                }
            });
        }
    });
    let copy_skill_name = skill.name.clone();
    let copy_existing_names = existing_names.clone();
    let favorite_count = skill.favorite_count.unwrap_or(0);
    let favorite_state = skill.is_favorited;
    rsx! {
        main { class: "view-skill-page",
            nav { aria_label: "Skill navigation",
                Link { to: SKILLS_PATH, "Skill list" }
                span { "{skill.name}" }
                if access.can_write_skills && owned(&skill, &access) {
                    button { r#type: "button", aria_label: "Switch to Edit mode", onclick: move |_| navigate(&navigator, skill_path(&id, "edit")), "Edit" }
                }
            }
            h1 { "{skill.name}" }
            p { "{skill_description(&skill)}" }
            if skill.visibility.as_deref() == Some("private") { span { aria_label: "Private skill", "Private" } }
            if let Some(origin) = origin_label(&skill) { span { "data-testid": "skill-builder-origin-badge", "{origin}" } }
            section { aria_label: "Skill instructions",
                h2 { "Instructions" }
                pre { "{skill.instructions}" }
            }
            if !skill.files.is_empty() {
                section { aria_label: "Skill files",
                    h2 { "Files" }
                    ul { SkillFileView { files: skill.files.clone() } }
                }
            }
            if access.can_write_skills {
                button {
                    r#type: "button",
                    "data-testid": "copy-skill-button",
                    onclick: move |_| {
                        copy_name.set(suggest_copy_name(&copy_skill_name, &copy_existing_names));
                        copy_error.set(None);
                        copy_open.set(true);
                    },
                    "Copy skill"
                }
            }
            if access.can_use_favorites && can_use_favorites(&access) {
                if access.auth_enabled && !access.authenticated {
                    span { role: "status", "Sign in to star this skill" }
                } else {
                    button { r#type: "button", aria_pressed: favorite_state.to_string(), onclick: move |_| favorite.call(()), if favorite_state { "Unstar" } else { "Star" } " " span { "{favorite_count}" } }
                }
            }
            if let Some(message) = favorite_error() {
                ErrorRetry { message: format!("Failed to update favorite: {message}"), on_retry: move |_| favorite.call(()) }
            }
            if matches!(&*own_skills.read(), Some(Err(_))) {
                ErrorRetry { message: "Failed to check existing skill names.".to_owned(), on_retry: move |_| own_skills.restart() }
            }
            if copy_open() {
                crate::ui::Dialog {
                    title: format!("Copy \"{}\"", skill.name),
                    dismissible: !copying(),
                    on_close: move |()| {
                        if !copying() {
                            copy_open.set(false);
                            copy_error.set(None);
                        }
                    },
                    div { "data-testid": "copy-skill-dialog",
                        p { "Creates a private copy in your skills that you can edit. The original stays untouched." }
                        label { r#for: "copy-skill-name", "New skill name" }
                        input {
                            id: "copy-skill-name",
                            "data-testid": "copy-skill-name-input",
                            value: "{copy_name}",
                            disabled: copying(),
                            oninput: move |event| { copy_name.set(event.value()); copy_error.set(None); },
                        }
                        if let Some(error) = copy_name_error(&copy_name(), &existing_names) {
                            p { role: "alert", "{error}" }
                        }
                        if let Some(message) = copy_error() {
                            ErrorRetry { message, on_retry: EventHandler::new(move |_| copy.call(())) }
                        }
                        button { r#type: "button", disabled: copying(), onclick: move |_| { if !copying() { copy_open.set(false); copy_error.set(None); } }, "Cancel" }
                        button {
                            r#type: "button",
                            "data-testid": "copy-skill-confirm",
                            disabled: copying() || copy_name().trim().is_empty() || copy_name_error(&copy_name(), &existing_names).is_some(),
                            onclick: move |_| copy.call(()),
                            if copying() { "Copying…" } else { "Copy skill" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SkillFileView(files: Vec<SkillFile>) -> Element {
    rsx! {
        for file in files {
            li { key: "{file.id.clone().unwrap_or_else(|| file.name.clone())}",
                span { "{file.name}" }
                if let Some(children) = file.children.clone() {
                    ul { SkillFileView { files: children } }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, description: &str) -> StoredSkill {
        StoredSkill {
            name: name.into(),
            description: description.into(),
            ..Default::default()
        }
    }

    #[test]
    fn filtering_matches_name_or_description_without_case() {
        let skills = vec![
            skill("Code reviewer", "Type safety"),
            skill("Doc summarizer", "Long reports"),
        ];
        assert_eq!(filtered_skills(&skills, "REVIEW").len(), 1);
        assert_eq!(filtered_skills(&skills, "reports").len(), 1);
        assert!(filtered_skills(&skills, "missing").is_empty());
        assert_eq!(filtered_skills(&skills, "  ").len(), 2);
    }

    #[test]
    fn enter_submits_but_shift_enter_composition_and_pending_do_not() {
        assert_eq!(submit_key("Enter", false, false, false), SubmitKey::Submit);
        assert_eq!(submit_key("Enter", true, false, false), SubmitKey::Newline);
        assert_eq!(submit_key("Enter", false, true, false), SubmitKey::Ignored);
        assert_eq!(submit_key("Enter", false, false, true), SubmitKey::Ignored);
        assert_eq!(submit_key("a", false, false, false), SubmitKey::Ignored);
    }

    #[test]
    fn file_json_omits_empty_content_and_children() {
        let body =
            serde_json::to_value(file("skill-md", "SKILL.md", Some("hello".into()))).unwrap();
        assert_eq!(body["id"], "skill-md");
        assert_eq!(body["name"], "SKILL.md");
        assert_eq!(body["type"], "file");
        assert_eq!(body["content"], "hello");
        assert!(body.get("children").is_none());
    }

    #[test]
    fn folder_json_omits_empty_content_and_keeps_children() {
        let body = serde_json::to_value(folder(
            "root",
            "helper",
            vec![file("skill-md", "SKILL.md", Some("hello".into()))],
        ))
        .unwrap();
        assert_eq!(body["type"], "folder");
        assert!(body.get("content").is_none());
        assert_eq!(body["children"][0]["name"], "SKILL.md");
    }

    #[test]
    fn empty_folder_json_omits_children() {
        let body = serde_json::to_value(folder("root", "helper", vec![])).unwrap();
        assert_eq!(body["type"], "folder");
        assert!(body.get("children").is_none());
        assert!(body.get("content").is_none());
    }

    #[test]
    fn empty_file_content_stays_an_empty_string() {
        let body =
            serde_json::to_value(file("license-md", "LICENSE.md", Some(String::new()))).unwrap();
        assert_eq!(body["content"], "");
    }

    #[test]
    fn saving_preserves_every_file_except_skill_markdown() {
        let license = file("license-md", "LICENSE.md", Some("MIT license text".into()));
        let reference = file("guide-md", "guide.md", Some("Reference bytes".into()));
        let script = file("run-sh", "run.sh", Some("#!/bin/sh\necho ok\n".into()));
        let files = vec![folder(
            "root",
            "my-helper",
            vec![
                file("skill-md", "SKILL.md", Some("Old instructions".into())),
                license.clone(),
                folder("references", "references", vec![reference.clone()]),
                folder("scripts", "scripts", vec![script.clone()]),
            ],
        )];
        let form = SkillForm {
            name: "Renamed helper".into(),
            description: "Helps".into(),
            instructions: "# Purpose\nNew help".into(),
            visibility: "public".into(),
            files: Some(files),
        };
        let body = serde_json::to_value(form.update().unwrap()).unwrap();
        assert_eq!(body["name"], "Renamed helper");
        assert_eq!(body["description"], "Helps");
        assert_eq!(body["instructions"], "# Purpose\nNew help");
        assert_eq!(body["visibility"], "public");
        assert!(body.get("id").is_none());
        let root = &body["files"][0];
        assert_eq!(root["name"], "my-helper");
        assert_eq!(root["children"][0]["name"], "SKILL.md");
        assert_eq!(root["children"][0]["content"], "# Purpose\nNew help");
        assert_eq!(root["children"][1], serde_json::to_value(&license).unwrap());
        assert_eq!(
            root["children"][2]["children"][0],
            serde_json::to_value(&reference).unwrap()
        );
        assert_eq!(
            root["children"][3]["children"][0],
            serde_json::to_value(&script).unwrap()
        );
    }

    #[test]
    fn saving_is_impossible_before_the_file_tree_loads() {
        assert!(SkillForm::default().update().is_none());
    }

    #[test]
    fn a_tree_without_skill_markdown_is_left_untouched() {
        let form = SkillForm {
            name: "Helper".into(),
            files: Some(vec![file("license-md", "LICENSE.md", Some("MIT".into()))]),
            ..Default::default()
        };
        let body = serde_json::to_value(form.update().unwrap()).unwrap();
        assert!(body.get("files").is_none());
    }

    #[test]
    fn copy_names_avoid_existing_collisions() {
        let existing = vec!["helper-copy".into(), "helper-copy-2".into()];
        assert_eq!(suggest_copy_name("helper", &[]), "helper-copy");
        assert_eq!(suggest_copy_name("helper", &existing), "helper-copy-3");
        assert_eq!(
            copy_name_error(" helper ", &["helper".into()]),
            Some("You already have a skill named \"helper\".".into())
        );
        assert_eq!(copy_name_error("unique", &existing), None);
    }

    #[test]
    fn registry_sources_accept_structured_and_github_values() {
        let mut structured = RegistrySkill {
            name: "helper".into(),
            top_source: Some(json!({"owner": "acme", "repo": "skills", "path": "skills/helper"})),
            ..Default::default()
        };
        let source = registry_source(&structured).unwrap();
        assert_eq!(
            (
                source.owner.as_str(),
                source.repo.as_str(),
                source.path.as_str()
            ),
            ("acme", "skills", "skills/helper")
        );
        structured.top_source = Some(json!(
            "https://github.com/acme/skills/tree/main/skills/helper"
        ));
        let source = registry_source(&structured).unwrap();
        assert_eq!(
            (source.owner.as_str(), source.repo.as_str()),
            ("acme", "skills")
        );
        assert_eq!(source.path, "tree/main/skills/helper");
        structured.top_source = Some(json!("not-a-repository"));
        assert!(registry_source(&structured).is_none());
    }

    #[test]
    fn copy_payload_is_private_and_tracks_origin() {
        let source = StoredSkill {
            id: "source-id".into(),
            name: "Source".into(),
            description: "Description".into(),
            instructions: "Instructions".into(),
            author_id: Some("author-id".into()),
            files: skill_structure("Source", "Instructions"),
            metadata: Some(json!({"other": true})),
            ..Default::default()
        };
        let body = copy_body(&source, "new-id".into(), "Source copy".into());
        assert_eq!(body["id"], "new-id");
        assert_eq!(body["visibility"], "private");
        assert_eq!(body["instructions"], "Instructions");
        assert_eq!(body["files"], serde_json::to_value(&source.files).unwrap());
        assert_eq!(body["metadata"]["other"], true);
        assert_eq!(body["metadata"]["origin"]["type"], "library-copy");
        assert_eq!(body["metadata"]["origin"]["sourceSkillId"], "source-id");
        assert_eq!(body["metadata"]["origin"]["sourceAuthorId"], "author-id");
        let anonymous = StoredSkill {
            author_id: None,
            ..source.clone()
        };
        let body = copy_body(&anonymous, "other-id".into(), "Other".into());
        assert!(body["metadata"]["origin"].get("sourceAuthorId").is_none());
    }

    #[test]
    fn visibility_defaults_follow_auth_mode() {
        assert_eq!(
            default_visibility(&AccessContext {
                auth_enabled: true,
                ..Default::default()
            }),
            "private"
        );
        assert_eq!(
            default_visibility(&AccessContext {
                auth_enabled: false,
                ..Default::default()
            }),
            "public"
        );
    }

    #[test]
    fn chat_history_and_delta_update_messages() {
        let mut chat = ChatState::default();
        apply_skill_stream(
            &mut chat,
            &[super::super::StreamEvent::Data(json!({
                "type": "thread-history",
                "payload": {"messages": [{"role": "user", "content": "Hello"}], "activeRunId": "run"}
            }))],
        );
        assert_eq!(chat.messages.len(), 1);
        assert!(chat.running);
        apply_skill_stream(
            &mut chat,
            &[super::super::StreamEvent::Data(
                json!({"type": "text-delta", "payload": {"id": "assistant-1", "text": "Hi"}}),
            )],
        );
        apply_skill_stream(
            &mut chat,
            &[super::super::StreamEvent::Data(
                json!({"type": "text-delta", "payload": {"id": "assistant-1", "text": " there"}}),
            )],
        );
        apply_skill_stream(
            &mut chat,
            &[super::super::StreamEvent::Data(json!({"type": "finish"}))],
        );
        assert_eq!(chat.messages.last().unwrap()["content"], "Hi there");
        assert_eq!(chat.messages.last().unwrap()["id"], "assistant-1");
        assert!(!chat.running);
    }
}

#[component]
fn RegistryDialog(
    client: BuilderClient,
    registry: Registry,
    installed_names: Vec<String>,
    visibility: String,
    on_close: EventHandler<()>,
    on_installed: EventHandler<String>,
    on_collision: EventHandler<String>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| None::<RegistrySkill>);
    let mut results = use_signal(|| None::<Result<Vec<RegistrySkill>, ClientError>>);
    let mut preview = use_signal(|| None::<Result<String, ClientError>>);
    let mut popular = use_signal(|| None::<Result<Vec<RegistrySkill>, ClientError>>);
    let mut installing = use_signal(|| false);
    let mut install_error = use_signal(|| None::<String>);
    let mut search_revision = use_signal(|| 0_u64);
    let mut preview_revision = use_signal(|| 0_u64);
    let popular_id = registry.id.clone();
    let popular_client = client.clone();
    let mut popular_revision = use_signal(|| 0_u64);
    use_effect(move || {
        popular_revision();
        let client = popular_client.clone();
        let id = popular_id.clone();
        spawn(async move {
            popular.set(None);
            let result = client
                .popular_registry(&id)
                .await
                .map(|response| response.skills);
            popular.set(Some(result));
        });
    });
    let search_client = client.clone();
    let search_registry = registry.id.clone();
    use_effect(move || {
        let current = search_revision();
        let text = query().trim().to_owned();
        let client = search_client.clone();
        let id = search_registry.clone();
        spawn(async move {
            if text.chars().count() < 2 {
                results.set(None);
                return;
            }
            sleep_ms(300).await;
            if *search_revision.peek() != current {
                return;
            }
            let result = client
                .search_registry(&id, &text)
                .await
                .map(|response| response.skills);
            if *search_revision.peek() == current {
                results.set(Some(result));
            }
        });
    });
    let preview_client = client.clone();
    let preview_registry = registry.id.clone();
    use_effect(move || {
        let current = preview_revision();
        let skill = selected().and_then(|skill| registry_source(&skill));
        let client = preview_client.clone();
        let id = preview_registry.clone();
        spawn(async move {
            let Some(skill) = skill else {
                preview.set(None);
                return;
            };
            preview.set(None);
            let result = client.preview_registry(&id, &skill).await;
            if *preview_revision.peek() == current {
                preview.set(Some(result));
            }
        });
    });
    let searching = query().trim().chars().count() >= 2;
    let displayed = if searching {
        match &*results.read() {
            Some(Ok(items)) => items.clone(),
            _ => vec![],
        }
    } else {
        match &*popular.read() {
            Some(Ok(items)) => items.clone(),
            _ => vec![],
        }
    };
    let loading = if searching {
        matches!(&*results.read(), None)
    } else {
        matches!(&*popular.read(), None)
    };
    let list_error = if searching {
        results
            .read()
            .as_ref()
            .and_then(|result| result.as_ref().err().cloned())
    } else {
        popular
            .read()
            .as_ref()
            .and_then(|result| result.as_ref().err().cloned())
    };
    let selected_skill = selected();
    let install_names = installed_names.clone();
    let install = use_callback({
        let client = client.clone();
        let id = registry.id.clone();
        move |()| {
            let Some(skill) = selected
                .peek()
                .as_ref()
                .and_then(|skill| registry_source(skill))
            else {
                return;
            };
            let collision_name = skill.name.clone();
            if installing() || install_names.iter().any(|name| name == &skill.name) {
                return;
            }
            installing.set(true);
            install_error.set(None);
            let input = RegistryInstallInput {
                owner: skill.owner,
                repo: skill.repo,
                skill_name: skill.name,
                visibility: visibility.clone(),
            };
            let client = client.clone();
            let id = id.clone();
            spawn(async move {
                match client.install_registry_skill(&id, input).await {
                    Ok(result) => on_installed.call(result.name),
                    Err(error) if error.status == Some(409) => {
                        install_error.set(Some("A skill with this name already exists. Open the existing skill instead.".into()));
                        on_collision.call(collision_name);
                    }
                    Err(error) => install_error
                        .set(Some(format!("Install failed: {}", visible_error(&error)))),
                }
                installing.set(false);
            });
        }
    });
    rsx! {
        crate::ui::Dialog {
            title: format!("Browse {}", registry.label),
            dismissible: !installing(),
            on_close: on_close.clone(),
            div { "data-testid": "builder-add-skill-dialog",
                p { "Find a public skill from {registry.label} and import it into your Builder skill library." }
                label { r#for: "registry-skill-search", "Search {registry.label}" }
                input {
                    id: "registry-skill-search",
                    r#type: "search",
                    placeholder: "Search {registry.label}",
                    "data-testid": "builder-add-skill-search",
                    value: "{query}",
                    oninput: move |event| {
                        query.set(event.value());
                        search_revision += 1;
                    },
                }
                div { class: "registry-columns",
                    section { aria_label: if searching { "Search results" } else { "Popular skills" },
                        h3 { if searching { "Search results" } else { "Popular skills" } }
                        if loading {
                            Loading {}
                        }
                        if let Some(error) = &list_error {
                            ErrorRetry {
                                message: format!("Failed to load registry skills: {}", visible_error(&error)),
                                on_retry: EventHandler::new(move |_| {
                                    if searching { search_revision += 1; } else { popular_revision += 1; }
                                }),
                            }
                        }
                        if !loading && list_error.is_none() && displayed.is_empty() {
                            p { if searching { "No skills found" } else { "No skills available" } }
                        }
                        ul {
                            for (index, skill) in displayed.into_iter().enumerate() {
                                li { key: "{index}-{skill.id}",
                                    button {
                                        r#type: "button",
                                        aria_pressed: selected_skill.as_ref().is_some_and(|selected| selected.id == skill.id).to_string(),
                                        onclick: move |_| {
                                            selected.set(Some(skill.clone()));
                                            preview_revision += 1;
                                            install_error.set(None);
                                        },
                                        strong { "{skill.name}" }
                                        if installed_names.iter().any(|name| name == &skill.name) {
                                            span { "Installed" }
                                        }
                                        span { "{skill.installs.unwrap_or(0)} installs" }
                                    }
                                }
                            }
                        }
                    }
                    section { aria_label: "Skill preview",
                        if let Some(skill) = &selected_skill {
                            h3 { "{skill.name}" }
                            match &*preview.read() {
                                None => rsx! { Loading {} },
                                Some(Err(error)) => rsx! {
                                    ErrorRetry {
                                        message: format!("Preview unavailable: {}", visible_error(error)),
                                        on_retry: EventHandler::new(move |_| preview_revision += 1),
                                    }
                                },
                                Some(Ok(content)) => rsx! { pre { class: "skill-preview", "{content}" } },
                            }
                        } else {
                            p { "Select a skill to preview" }
                        }
                    }
                }
                if let Some(message) = install_error() {
                    ErrorRetry { message, on_retry: EventHandler::new(move |_| install.call(())) }
                }
                button { r#type: "button", disabled: installing(), onclick: move |_| on_close.call(()), "Cancel" }
                button {
                    r#type: "button",
                    "data-testid": "builder-install-skill-button",
                    disabled: installing()
                        || selected_skill.as_ref().and_then(registry_source).is_none()
                        || selected_skill.as_ref().is_some_and(|skill| installed_names.iter().any(|name| name == &skill.name)),
                    onclick: move |_| install.call(()),
                    if installing() { "Installing…" } else if selected_skill.as_ref().is_some_and(|skill| installed_names.iter().any(|name| name == &skill.name)) { "Already installed" } else { "Install" }
                }
            }
        }
    }
}
