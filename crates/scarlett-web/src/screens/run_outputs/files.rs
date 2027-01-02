use dioxus::prelude::*;

use super::client::{ApiError, FileDiff, FilesPage, Scope};
use super::model::files;
use super::shell::{self, EvidenceNav, ScreenContext};

#[derive(Clone, Debug, PartialEq)]
struct FilesData {
    page: FilesPage,
    run_status: Option<String>,
    commits: Vec<super::client::Commit>,
    fetched_at: f64,
}

async fn load_files(
    run: super::client::ProjectRun,
    scope: Scope,
    commit: Option<String>,
) -> Result<FilesData, ApiError> {
    let initial = super::client::Selection::Scope(scope);
    let (commits, page, run_info) =
        futures::future::join3(run.commits(), run.files(&initial), run.run()).await;
    let run_info = run_info?;
    let mut page = page?;
    let commits = match (commit.is_some(), commits) {
        (false, Ok(commits)) => commits,
        (false, Err(_)) => Vec::new(),
        (true, Ok(commits)) => commits,
        (true, Err(error)) => return Err(error),
    };
    if commit.is_some() && files::commit_picker_visible(&page.meta) {
        let option = commit.as_deref().and_then(|sha| {
            files::commit_options(&commits)
                .into_iter()
                .find(|option| option.sha == sha)
        });
        let selection = files::selection_for(scope, option.as_ref(), &page.meta.source);
        if selection != initial {
            page = run.files(&selection).await?;
        }
    }
    Ok(FilesData {
        page,
        run_status: Some(run_info.status().to_owned()),
        commits,
        fetched_at: shell::now_millis(),
    })
}

#[component]
pub fn FilesScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut scope = use_signal(|| {
        context
            .first("scope")
            .and_then(Scope::parse)
            .unwrap_or(Scope::Committed)
    });
    let mut commit = use_signal(|| context.first("commit").map(str::to_owned));
    let mut data = use_signal(|| None::<Result<FilesData, ApiError>>);
    let mut loading = use_signal(|| true);
    let mut refresh_error = use_signal(|| None::<ApiError>);
    let mut transition_toast = use_signal(|| None::<String>);
    let mut up_to_date = use_signal(|| false);
    let mut selected = use_signal(|| shell::deep_link());
    let mut split = use_signal(|| true);
    let run = context.run();
    let mut generation = use_signal(|| 0u64);
    use_effect(move || {
        let _ = revision();
        let current_scope = scope();
        let current_commit = commit();
        let run = run.clone();
        let request_generation = generation.peek().wrapping_add(1);
        *generation.write() = request_generation;
        loading.set(true);
        up_to_date.set(false);
        transition_toast.set(None);
        spawn(async move {
            let result = load_files(run, current_scope, current_commit).await;
            if *generation.peek() != request_generation {
                return;
            }
            match result {
                Ok(next) => {
                    let (unchanged, transition) = {
                        let previous = data.peek();
                        let previous = previous.as_ref().and_then(|result| result.as_ref().ok());
                        let unchanged = previous.is_some_and(|current| {
                            current.page.meta.to_sha.is_some()
                                && current.page.meta.to_sha == next.page.meta.to_sha
                        });
                        let transition = previous.and_then(|current| {
                            files::empty_transition_toast(
                                current.page.meta.total_changed,
                                next.page.meta.total_changed,
                            )
                            .map(str::to_owned)
                        });
                        (unchanged, transition)
                    };
                    transition_toast.set(transition);
                    up_to_date.set(unchanged);
                    refresh_error.set(None);
                    data.set(Some(Ok(next)));
                }
                Err(error) if data.peek().as_ref().is_some_and(Result::is_ok) => {
                    refresh_error.set(Some(error))
                }
                Err(error) => data.set(Some(Err(error))),
            }
            loading.set(false);
        });
    });
    let current = data();
    let refreshing = loading();
    let refresh = files::refresh_control(refreshing, up_to_date());
    let commits_visible = current
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|data| files::commit_picker_visible(&data.page.meta));
    rsx! {
        main { class: "run-outputs-files-screen",
            EvidenceNav { context: context.clone(), active: None }
            div { onkeydown: move |event: Event<KeyboardData>| {
            if shell::keyboard_ignored(&event) { return; }
            let key = event.key().to_string();
            if key != "j" && key != "k" { return; }
            let next_path = {
                let snapshot = data.peek();
                let Some(Ok(data)) = snapshot.as_ref() else { return };
                let current = selected.peek().as_ref().and_then(|path| data.page.data.iter().position(|diff| diff.path() == path));
                files::next_file_index(&key, current, data.page.data.len(), false, false)
                    .map(|index| data.page.data[index].path().to_owned())
            };
            if let Some(path) = next_path {
                selected.set(Some(path.clone()));
                shell::set_hash(Some(&path), true);
                shell::focus_element(&format!("run-file:{path}"));
                event.prevent_default();
            }
        },
            h1 { "Files Changed" }
            div { class: "run-outputs-files-toolbar",
                label { r#for: "run-outputs-diff-selection", "Diff selection" }
                select {
                    id: "run-outputs-diff-selection",
                    aria_label: "Diff selection",
                    value: commit().unwrap_or_else(|| format!("scope:{}", scope().as_str())),
                    onchange: move |event| {
                        let value = event.value();
                        if commits_visible {
                            if let Some(sha) = value.strip_prefix("commit:") {
                                commit.set(Some(sha.to_owned()));
                                shell::set_query("commit", Some(sha), true);
                                shell::set_query("scope", None, true);
                            }
                        }
                        if let Some(scope_value) = value.strip_prefix("scope:").and_then(Scope::parse) {
                            commit.set(None);
                            scope.set(scope_value);
                            shell::set_query("commit", None, true);
                            shell::set_query("scope", Some(scope_value.as_str()), true);
                        }
                        selected.set(None);
                        shell::set_hash(None, true);
                        shell::retry(&mut revision);
                    },
                    for option in Scope::ALL {
                        option { value: "scope:{option.as_str()}", selected: commit().is_none() && scope() == option, "{option.label()}" }
                    }
                    if commits_visible {
                        if let Some(Ok(data)) = current.as_ref() {
                            for option in files::commit_options(&data.commits) {
                                option {
                                    key: "{option.sha}",
                                    value: "commit:{option.sha}",
                                    title: "{option.title}",
                                    selected: commit().as_deref() == Some(option.sha.as_str()),
                                    "{option.label}"
                                }
                            }
                        }
                    }
                }
                if let Some(Ok(data)) = current.as_ref() {
                    p { "{shell::changed_summary(data.page.meta.total_changed, data.page.meta.stats.additions, data.page.meta.stats.deletions)}" }
                    if let Some(freshness) = files::freshness(&data.page.meta, shell::timestamp_age(data.page.meta.to_sha_committed_at.as_deref()), Some(shell::elapsed_seconds(data.fetched_at))) {
                        span { aria_live: "polite", "{freshness}" }
                    }
                }
                div {
                    button { r#type: "button", aria_pressed: split(), disabled: refreshing, onclick: move |_| split.set(true), "Split" }
                    button { r#type: "button", aria_pressed: !split(), disabled: refreshing, onclick: move |_| split.set(false), "Stacked" }
                }
                button {
                    r#type: "button",
                    aria_label: if refreshing { "Refreshing files" } else { "Refresh files" },
                    title: refresh.title,
                    disabled: refresh.disabled,
                    onclick: move |_| shell::retry(&mut revision),
                    "Refresh"
                }
            }
            if let Some(message) = transition_toast() {
                output { class: "run-outputs-empty-transition", role: "status", "{message}" }
            }
            if let Some(error) = refresh_error() {
                shell::Notice { message: format!("Couldn't refresh files. {}", files::file_error(error.status, error.request_id.as_deref())), error: true, on_retry: Some(EventHandler::new(move |_| shell::retry(&mut revision))) }
            }
            match current.as_ref() {
                None if refreshing => rsx! { shell::Loading { label: "Loading files…" } },
                Some(Err(error)) => rsx! {
                    shell::Failure { title: "Couldn't load files".to_owned(), message: files::file_error(error.status, error.request_id.as_deref()), on_retry: move |_| shell::retry(&mut revision) }
                },
                Some(Ok(data)) => rsx! {
                    FilesPageView {
                        data: data.clone(),
                        selected: selected(),
                        split: split(),
                        on_select: move |path: String| {
                            selected.set(Some(path.clone()));
                            shell::set_hash(Some(&path), true);
                            shell::focus_element(&format!("run-file:{path}"));
                        },
                    }
                },
                _ => rsx! {},
            }
            }
        }
    }
}

#[component]
fn FilesPageView(
    data: FilesData,
    selected: Option<String>,
    split: bool,
    on_select: EventHandler<String>,
) -> Element {
    let empty_kind = files::empty_kind(
        data.run_status.as_deref(),
        data.page.meta.total_changed,
        data.page.meta.degraded,
    );
    let deep_link_missing = selected
        .as_deref()
        .is_some_and(|path| !data.page.data.iter().any(|diff| diff.path() == path));
    rsx! {
        if data.page.meta.degraded {
            if let Some(copy) = files::degraded_copy(data.page.meta.degraded_reason.as_deref()) {
                div { class: "run-outputs-warning", role: "status", "{copy}" }
            }
        }
        if deep_link_missing {
            if let Some(path) = selected.as_deref() {
                p { role: "status", "{files::deep_link_toast(path, false).unwrap_or_default()}" }
            }
        }
        if data.page.data.is_empty() {
            output { class: "run-outputs-empty", "{files::empty_copy(empty_kind)}" }
        } else {
            ul { class: "run-outputs-files", aria_label: "Changed files",
                for (index, diff) in data.page.data.iter().enumerate() {
                    FileRow {
                        key: "{diff.path()}",
                        selected: selected.as_deref() == Some(diff.path()),
                        split,
                        on_select: on_select.clone(),
                        index,
                        diff: diff.clone(),
                    }
                }
            }
        }
        if data.page.meta.truncated || data.page.meta.files_omitted_by_budget > 0 {
            p { role: "status", "Some files were omitted because the diff exceeded its size budget." }
        }
    }
}

#[component]
fn FileRow(
    diff: FileDiff,
    selected: bool,
    split: bool,
    on_select: EventHandler<String>,
    index: usize,
) -> Element {
    let path = diff.path().to_owned();
    let placeholder = files::placeholder(
        diff.sensitive,
        diff.binary,
        diff.change_kind.as_deref(),
        diff.truncated,
        diff.truncation_reason.as_deref(),
    );
    let kind = diff.change_kind.as_deref().unwrap_or("modified");
    let markdown = files::markdown_previewable(
        diff.change_kind.as_deref(),
        &path,
        diff.new_file.contents.is_some(),
        placeholder.is_some(),
    );
    let mut preview = use_signal(|| markdown);
    let row_path = path.clone();
    let select_path = path.clone();
    rsx! {
        li {
            id: "run-file:{row_path}",
            class: if selected { "run-outputs-file run-outputs-selected" } else { "run-outputs-file" },
            tabindex: "-1",
            "data-run-file-row": "true",
            aria_label: "{kind}: {row_path}",
            "data-file-index": index,
            div {
                button { r#type: "button", aria_pressed: selected, onclick: move |_| on_select.call(select_path.clone()), "{path}" }
                if let Some(placeholder) = placeholder { span { role: "status", "{placeholder}" } }
                if markdown {
                    button {
                        r#type: "button",
                        aria_pressed: preview(),
                        onclick: move |_| preview.toggle(),
                        if preview() { "Changes" } else { "Preview" }
                    }
                }
            }
            if selected {
                FilePreview { diff: diff.clone(), split, markdown_preview: preview() }
            }
        }
    }
}

#[component]
fn MarkdownInline(parts: Vec<files::MarkdownInline>) -> Element {
    rsx! {
        for part in parts {
            match part {
                files::MarkdownInline::Text(text) => rsx! { "{text}" },
                files::MarkdownInline::Code(text) => rsx! { code { "{text}" } },
            }
        }
    }
}

#[component]
fn MarkdownPreview(source: String) -> Element {
    let blocks = files::markdown_blocks(&source);
    rsx! {
        article { class: "run-outputs-markdown-preview", "data-markdown-preview": "true",
            for block in blocks {
                match block {
                    files::MarkdownBlock::Heading(level, text) => rsx! {
                        match level {
                            1 => rsx! { h1 { MarkdownInline { parts: files::markdown_inline(&text) } } },
                            2 => rsx! { h2 { MarkdownInline { parts: files::markdown_inline(&text) } } },
                            3 => rsx! { h3 { MarkdownInline { parts: files::markdown_inline(&text) } } },
                            4 => rsx! { h4 { MarkdownInline { parts: files::markdown_inline(&text) } } },
                            5 => rsx! { h5 { MarkdownInline { parts: files::markdown_inline(&text) } } },
                            _ => rsx! { h6 { MarkdownInline { parts: files::markdown_inline(&text) } } },
                        }
                    },
                    files::MarkdownBlock::Paragraph(text) => rsx! { p { MarkdownInline { parts: files::markdown_inline(&text) } } },
                    files::MarkdownBlock::Code(text) => rsx! { pre { code { "{text}" } } },
                    files::MarkdownBlock::List(items) => rsx! {
                        ul {
                            for item in items {
                                li { MarkdownInline { parts: files::markdown_inline(&item) } }
                            }
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn FilePreview(diff: FileDiff, split: bool, markdown_preview: bool) -> Element {
    let path = diff.path().to_owned();
    let placeholder = files::placeholder(
        diff.sensitive,
        diff.binary,
        diff.change_kind.as_deref(),
        diff.truncated,
        diff.truncation_reason.as_deref(),
    );
    let can_markdown = files::markdown_previewable(
        diff.change_kind.as_deref(),
        &path,
        diff.new_file.contents.is_some(),
        placeholder.is_some(),
    );
    rsx! {
        section { class: "run-outputs-file-preview", aria_label: "File diff",
            h2 { "{path}" }
            if can_markdown && markdown_preview {
                if let Some(contents) = diff.new_file.contents.as_deref() {
                    MarkdownPreview { source: contents.to_owned() }
                }
            } else if let Some(patch) = diff.unified_patch.as_deref() {
                pre { "data-diff-style": if split { "split" } else { "unified" }, "{patch}" }
            } else if let Some(placeholder) = placeholder {
                p { role: "status", "{placeholder}" }
            } else {
                div { class: "run-outputs-file-contents",
                    if split {
                        section {
                            h3 { "{diff.old_file.name}" }
                            if let Some(contents) = diff.old_file.contents.as_deref() { pre { "{contents}" } }
                        }
                        section {
                            h3 { "{diff.new_file.name}" }
                            if let Some(contents) = diff.new_file.contents.as_deref() { pre { "{contents}" } }
                        }
                    } else if let Some(contents) = diff.new_file.contents.as_deref() {
                        pre { "{contents}" }
                    } else {
                        p { role: "status", "No inline contents were recorded for this file." }
                    }
                }
            }
        }
    }
}
