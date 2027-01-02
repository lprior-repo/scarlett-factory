use std::rc::Rc;

use dioxus::{core::spawn_forever, prelude::*};

use super::{
    address,
    api::{Client, Failure},
    fields::{Content, Crumbs, Details, EditLayout, Section, Variables, submit, use_schema},
    model::{Draft, PromptBlock, Source, Version, VersionMark, version_mark},
    query::{Refresh, use_query},
    widgets::{
        LoadFailure, Modal, Problem, RetryButton, Skeleton, StaleNotice, Toasts, toast_error,
        toast_success,
    },
};
use crate::{
    dates::decision_time,
    ui::{Button, Icon},
};

#[derive(Clone, PartialEq)]
struct Page {
    client: Client,
    block_id: String,
    writing: Signal<bool>,
    block: Refresh,
    versions: Refresh,
    saved: Signal<Option<(u64, Rc<PromptBlock>)>>,
}

impl Page {
    fn latest(&self) -> String {
        address::edit(self.client.project(), &self.block_id, None)
    }

    fn list(&self) -> String {
        address::list(self.client.project(), None)
    }

    fn start(&self) -> bool {
        let mut writing = self.writing;
        !writing.replace(true)
    }

    fn settle(&self) -> bool {
        let mut writing = self.writing;
        writing.try_write().is_ok_and(|mut writing| {
            *writing = false;
            true
        })
    }

    fn reload(&self) {
        self.block.run();
        self.versions.run();
    }
}

fn hides_block(error: &Failure) -> bool {
    matches!(error.status(), Some(401 | 403 | 404))
}

pub(super) fn selected_block(
    saved: Option<(u64, Rc<PromptBlock>)>,
    fetched_revision: u64,
    fetched: Option<Rc<PromptBlock>>,
    hide_fetched: bool,
) -> Option<Rc<PromptBlock>> {
    match saved.filter(|(revision, _)| *revision == fetched_revision) {
        Some((_, block)) => Some(block),
        None if hide_fetched => None,
        None => fetched,
    }
}

#[component]
pub(super) fn EditScreen(
    project_id: String,
    block_id: String,
    version_id: Option<String>,
) -> Element {
    let client = Client::browser(&project_id);
    let writing = use_signal(|| false);
    let mut saved = use_signal(|| None::<(u64, Rc<PromptBlock>)>);
    let block = use_query(block_id.clone(), false, {
        let client = client.clone();
        move |id: String| {
            let client = client.clone();
            async move { client.block(&id).await }
        }
    });
    let versions = use_query(block_id.clone(), false, {
        let client = client.clone();
        move |id: String| {
            let client = client.clone();
            async move { client.versions(&id).await }
        }
    });
    let cms = use_query((), false, {
        let client = client.clone();
        move |()| {
            let client = client.clone();
            async move { client.cms_enabled().await }
        }
    });
    let can_delete = cms.data().is_some_and(|enabled| *enabled);
    let list = address::list(&project_id, None);
    let page = Page {
        client,
        block_id: block_id.clone(),
        writing,
        block: block.refresher(),
        versions: versions.refresher(),
        saved,
    };
    let error = block.error();
    let fetched = block.data();
    let fetched_revision = block.refresher().revision();
    use_effect(use_reactive!(|fetched_revision| {
        if saved
            .peek()
            .as_ref()
            .is_some_and(|(revision, _)| *revision != fetched_revision)
        {
            saved.set(None);
        }
    }));
    let data = selected_block(
        saved.read().clone(),
        fetched_revision,
        fetched,
        error.as_ref().is_some_and(hides_block),
    );
    let name = data
        .as_ref()
        .map(|block| block.source.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| block_id.clone());
    let version_id = version_id.filter(|id| !id.is_empty());
    let all_versions = versions.data();
    let latest_id = all_versions
        .as_ref()
        .and_then(|versions| versions.first())
        .map(|version| version.id.clone());
    rsx! {
        main { class: "prompt-page", "data-testid": "prompt-edit-page",
            Crumbs { list, current: name.clone(),
                if let Some(block) = &data {
                    div { class: "actions",
                        if block.has_draft { span { class: "prompt-badge", "Unpublished changes" } }
                        VersionMenu {
                            page: page.clone(), versions: all_versions, failed: versions.error().is_some(),
                            active_id: block.active_version_id.clone(), picked: version_id.clone(),
                        }
                        if can_delete { DeleteAction { page: page.clone(), name } }
                    }
                } else if error.is_none() {
                    Skeleton { label: "Loading actions", rows: 1 }
                }
            }
            h1 { class: "visually-hidden", "{block_id}" }
            if let Some(block) = data {
                if let Some(error) = error {
                    StaleNotice { error, refresh: page.block }
                }
                if let Some(version_id) = version_id {
                    for id in [version_id] {
                        VersionEditor { key: "{id}", page: page.clone(), block: block.clone(), version_id: id, latest_id: latest_id.clone() }
                    }
                } else {
                    Editor { page, source: block.source.clone(), block, previous: None }
                }
            } else if let Some(error) = error {
                if error.status() == Some(404) {
                    Problem { title: "Prompt block not found" }
                } else {
                    LoadFailure { title: "Couldn't load this prompt block", error, refresh: page.block }
                }
            } else {
                EditSkeleton {}
            }
            Toasts {}
        }
    }
}

#[component]
fn EditSkeleton() -> Element {
    rsx! {
        EditLayout {
            sidebar: rsx! {
                Skeleton { label: "Loading details" }
                Skeleton { label: "Loading variables" }
                Skeleton { label: "Loading agents", rows: 2 }
            },
            Skeleton { label: "Loading content", rows: 8 }
        }
    }
}

#[component]
fn VersionMenu(
    page: Page,
    versions: Option<Rc<Vec<Version>>>,
    failed: bool,
    active_id: Option<String>,
    picked: Option<String>,
) -> Element {
    let navigator = use_navigator();
    let Some(versions) = versions else {
        return if failed {
            rsx! {
                span { class: "muted", role: "status", "Versions unavailable" }
                RetryButton { refresh: page.versions }
            }
        } else {
            rsx! { Skeleton { label: "Loading versions", rows: 1 } }
        };
    };
    let is_listed = picked
        .as_ref()
        .is_none_or(|id| versions.iter().any(|version| version.id == *id));
    rsx! {
        select {
            class: "prompt-version", aria_label: "Version", "data-testid": "prompt-version",
            onchange: move |event| {
                let id = event.value();
                navigator.push(address::edit(page.client.project(), &page.block_id, Some(id.as_str()).filter(|id| !id.is_empty())));
            },
            option { value: "", selected: picked.is_none(), "Latest" }
            if !is_listed && let Some(id) = &picked {
                option { value: "{id}", selected: true, "{id}" }
            }
            for version in versions.iter() {
                option { key: "{version.id}", value: "{version.id}", selected: picked.as_deref() == Some(version.id.as_str()),
                    "v{version.version_number} · {decision_time(&version.created_at)}"
                    match version_mark(&versions, version, active_id.as_deref()) {
                        Some(VersionMark::Published) => " · Published",
                        Some(VersionMark::Draft) => " · Draft",
                        None => "",
                    }
                }
            }
        }
    }
}

#[component]
fn DeleteAction(page: Page, name: String) -> Element {
    let mut open = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let navigator = use_navigator();
    let writing = page.writing;
    let confirm = move |_| {
        if !page.start() {
            return;
        }
        failure.set(None);
        let page = page.clone();
        spawn_forever(async move {
            let result = page.client.delete(&page.block_id).await;
            let is_open = page.settle();
            match result {
                Ok(()) => {
                    toast_success("Prompt block deleted");
                    if is_open {
                        navigator.push(page.list());
                    }
                }
                Err(error) => {
                    let message = error.to_string();
                    if let Ok(mut failure) = failure.try_write() {
                        *failure = Some(message.clone());
                    }
                    toast_error(message);
                }
            }
        });
    };
    rsx! {
        button {
            r#type: "button", class: "action danger", "data-testid": "prompt-block-delete", aria_haspopup: "dialog",
            disabled: writing(),
            onclick: move |_| {
                failure.set(None);
                open.set(true);
            },
            {Icon::Cancel.draw()} "Delete"
        }
        Modal {
            open, id: "prompt-block-delete-dialog", alert: true, busy: writing(),
            title: "Delete prompt block?",
            description: "This permanently deletes \"{name}\". This cannot be undone.",
            if let Some(failure) = failure() { p { class: "error", role: "alert", "{failure}" } }
            div { class: "actions prompt-dialog-actions",
                Button { test_id: "prompt-block-delete-cancel", disabled: writing(), onclick: move |_| open.set(false), "Cancel" }
                button {
                    r#type: "button", class: "action danger", "data-testid": "prompt-block-delete-confirm",
                    disabled: writing(), onclick: confirm,
                    if writing() { "Deleting…" } else { "Delete prompt block" }
                }
            }
        }
    }
}

#[component]
fn VersionEditor(
    page: Page,
    block: Rc<PromptBlock>,
    version_id: String,
    latest_id: Option<String>,
) -> Element {
    let version = use_query((page.block_id.clone(), version_id), false, {
        let client = page.client.clone();
        move |(block, version): (String, String)| {
            let client = client.clone();
            async move { client.version(&block, &version).await }
        }
    });
    let navigator = use_navigator();
    let latest = page.latest();
    let error = version.error();
    let refresh = version.refresher();
    let data = version
        .data()
        .filter(|_| !error.as_ref().is_some_and(hides_block));
    let Some(version) = data else {
        let Some(error) = error else {
            return rsx! { EditSkeleton {} };
        };
        return rsx! {
            Problem { title: "Couldn't load this version", detail: "Edit the latest version instead, or pick another one.", failed: true,
                div { class: "actions",
                    Button { onclick: move |_| { navigator.push(latest.clone()); }, "View latest version" }
                    if error.status() != Some(404) { RetryButton { refresh } }
                }
            }
        };
    };
    let previous = latest_id
        .filter(|latest| *latest != version.id)
        .map(|_| version.id.clone());
    rsx! {
        if let Some(error) = error { StaleNotice { error, refresh } }
        Editor { page, source: version.source.clone(), block, previous }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Running {
    Save,
    Publish,
    Activate,
}

#[component]
fn Editor(page: Page, source: Source, block: Rc<PromptBlock>, previous: Option<String>) -> Element {
    let open = use_signal(|| true);
    let mut draft = use_signal(|| Draft::new(&source));
    use_effect(use_reactive!(|source| {
        draft.write().refresh(&source);
    }));
    let schema = use_schema(draft);
    let mut running = use_signal(|| None::<Running>);
    let navigator = use_navigator();
    let mut finish = move || {
        if let Ok(mut running) = running.try_write() {
            *running = None;
        }
    };
    let save = {
        let page = page.clone();
        move |_| {
            if *page.writing.peek() {
                return;
            }
            let Some(form) = submit(draft) else { return };
            page.start();
            running.set(Some(Running::Save));
            let mut page = page.clone();
            spawn_forever(async move {
                let result = page.client.save(&page.block_id, &form.params()).await;
                let is_open = page.settle() && open.try_read().is_ok();
                finish();
                match result {
                    Ok(saved) => {
                        toast_success("Draft saved");
                        if is_open {
                            let revision = page.block.revision();
                            if let Ok(mut draft) = draft.try_write() {
                                draft.mark_saved(form);
                            }
                            if let Ok(mut saved_state) = page.saved.try_write() {
                                *saved_state = Some((revision, Rc::new(saved)));
                            }
                            page.reload();
                        }
                    }
                    Err(error) => toast_error(format!("Failed to save draft: {error}")),
                }
            });
        }
    };
    let publish = {
        let page = page.clone();
        move |_| {
            if *page.writing.peek() {
                return;
            }
            let Some(form) = submit(draft) else { return };
            page.start();
            running.set(Some(Running::Publish));
            let page = page.clone();
            spawn_forever(async move {
                let result = page.client.publish(&page.block_id, &form.params()).await;
                let is_open = page.settle() && open.try_read().is_ok();
                finish();
                match result {
                    Ok(()) => {
                        toast_success("Prompt block published");
                        if is_open {
                            navigator.push(page.list());
                        }
                    }
                    Err(error) => {
                        toast_error(format!("Failed to publish: {error}"));
                        if is_open {
                            page.reload();
                        }
                    }
                }
            });
        }
    };
    let is_writing = (page.writing)();
    let is_dirty = draft.read().is_dirty();
    let notice = previous.map(|version| {
        let published = block.active_version_id.as_deref() == Some(version.as_str());
        let latest = page.latest();
        let page = page.clone();
        let activate = move |_| {
            if !page.start() {
                return;
            }
            running.set(Some(Running::Activate));
            let (page, version) = (page.clone(), version.clone());
            spawn_forever(async move {
                let result = page.client.activate(&page.block_id, &version).await;
                let is_open = page.settle() && open.try_read().is_ok();
                finish();
                match result {
                    Ok(()) => {
                        toast_success("Version published");
                        if is_open {
                            navigator.push(page.list());
                        }
                    }
                    Err(error) => toast_error(format!("Failed to publish version: {error}")),
                }
            });
        };
        rsx! {
            div { class: "prompt-notice", role: "note", "data-testid": "prompt-previous-version",
                p { strong { "This is a previous version" } " You are seeing a specific version of the prompt block." }
                div { class: "actions",
                    Button { icon: Icon::Review, onclick: move |_| { navigator.push(latest.clone()); }, "View latest version" }
                    Button { icon: Icon::Done, disabled: published || is_writing, onclick: activate,
                        if running() == Some(Running::Activate) { "Publishing…" } else { "Publish this version" }
                    }
                }
            }
        }
    });
    rsx! {
        EditLayout {
            sidebar: rsx! {
                Details { draft }
                Variables { draft }
                UsedBy { page: page.clone() }
            },
            actions: rsx! {
                Button { disabled: !is_dirty || is_writing, test_id: "prompt-save", icon: Icon::Item, onclick: save,
                    if running() == Some(Running::Save) { "Saving…" } else { "Save" }
                }
                Button { primary: true, disabled: (!block.has_draft && !is_dirty) || is_writing, test_id: "prompt-publish", icon: Icon::Done, onclick: publish,
                    if running() == Some(Running::Publish) { "Publishing…" } else { "Publish" }
                }
            },
            notice,
            Content { draft, schema }
        }
    }
}

#[component]
fn UsedBy(page: Page) -> Element {
    let agents = use_query(page.block_id.clone(), false, {
        let client = page.client.clone();
        move |id: String| {
            let client = client.clone();
            async move { client.agents_using(&id).await }
        }
    });
    let (data, error, refresh) = (agents.data(), agents.error(), agents.refresher());
    rsx! {
        Section { id: "prompt-used-by-title", title: "Used by", subtitle: "Agents that reference this prompt block.",
            if let Some(agents) = data {
                if agents.is_empty() {
                    p { class: "muted", "Not referenced by any agents yet." }
                } else {
                    ul { class: "prompt-used-by", "data-testid": "prompt-used-by",
                        for agent in agents.iter() {
                            li { key: "{agent.id}",
                                Link { to: address::agent(page.client.project(), &agent.id), {Icon::Agent.draw()} "{agent.label()}" }
                            }
                        }
                    }
                }
            } else if error.is_some() {
                p { class: "error", role: "alert", "Couldn't load the agents that use this block." }
                RetryButton { refresh }
            } else {
                Skeleton { label: "Loading agents", rows: 2 }
            }
        }
    }
}
