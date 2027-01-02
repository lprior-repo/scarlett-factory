use dioxus::prelude::*;

use super::client::{ApiError, Artifact, Stage};
use super::model::artifacts;
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};

#[derive(Clone, Debug)]
struct ArtifactsData {
    entries: Vec<Artifact>,
    stages: Vec<Stage>,
}

#[component]
pub fn ArtifactsScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<ArtifactsData, ApiError>>);
    let mut stage_data = use_signal(|| None::<Result<Vec<Stage>, ApiError>>);
    let mut refresh_error = use_signal(|| None::<ApiError>);
    let run = context.run();
    use_effect(move || {
        let _ = revision();
        let request_generation = generation.peek().wrapping_add(1);
        *generation.write() = request_generation;
        let run = run.clone();
        spawn(async move {
            let (entries, stages) = futures::future::join(run.artifacts(), run.stages()).await;
            if *generation.peek() != request_generation {
                return;
            }
            let artifact_stages = stages.as_ref().ok().cloned().unwrap_or_default();
            stage_data.set(Some(stages));
            let update = {
                let current = data.peek();
                shell::apply_generation(
                    *generation.peek(),
                    request_generation,
                    &current,
                    entries.map(|entries| ArtifactsData {
                        entries,
                        stages: artifact_stages,
                    }),
                )
            };
            if let Some((next, error)) = update {
                data.set(next);
                refresh_error.set(error);
            }
        });
    });
    let loaded = data();
    let stages = stage_data();
    rsx! {
        EvidenceShell { context: context.clone(), active: Some(EvidenceTab::Artifacts), stages,
            h1 { "Artifacts" }
            button { r#type: "button", onclick: move |_| shell::retry(&mut revision), "Refresh artifacts" }
            if let Some(error) = refresh_error() {
                shell::Notice { message: shell::error_text(&error, "Couldn't refresh artifacts."), error: true, on_retry: Some(EventHandler::new(move |_| shell::retry(&mut revision))) }
            }
            match &loaded {
                None => rsx! { shell::Loading { label: "Loading artifacts…" } },
                Some(Err(error)) => rsx! { shell::Failure { title: "Couldn't load artifacts".to_owned(), message: shell::error_text(error, "Couldn't load artifacts."), on_retry: move |_| shell::retry(&mut revision) } },
                Some(Ok(ArtifactsData { entries, stages })) => {
                    let files = artifacts::group_by_file(entries, stages);
                    let summary = artifacts::summarize(&files);
                    let (empty_title, empty_description) = artifacts::empty_copy();
                    let versioned = summary.captures > summary.files;
                    let file_count = if summary.files == 1 { "1 file".to_owned() } else { format!("{} files", summary.files) };
                    let capture_count = format!("{} versions", summary.captures);
                    let byte_count = if versioned {
                        format!("{} latest · {} stored", artifacts::bytes(summary.latest_bytes), artifacts::bytes(summary.stored_bytes))
                    } else {
                        format!("{} total", artifacts::bytes(summary.latest_bytes))
                    };
                    rsx! {
                        if files.is_empty() {
                            shell::Empty { title: empty_title, description: empty_description }
                        } else {
                            div { class: "run-outputs-artifact-summary",
                                h2 { "{file_count}" }
                                if versioned { span { " · {capture_count}" } }
                                span { "{byte_count}" }
                                DownloadAll { run: context.run(), files: summary.files, captures: summary.captures }
                            }
                            section { class: "run-outputs-artifacts",
                                for file in files {
                                    ArtifactFile { key: "{file.path}", run: context.run(), file }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_refresh_error_retains_last_successful_entries() {
        let entry = Artifact {
            stage_id: "build".to_owned(),
            node_slug: "build".to_owned(),
            retry: 0,
            relative_path: "out/result.txt".to_owned(),
            size: 12,
        };
        let current = Some(Ok(ArtifactsData {
            entries: vec![entry],
            stages: Vec::new(),
        }));
        let error = ApiError::transport("offline");
        let (next, refresh_error) =
            shell::apply_generation(2, 2, &current, Err(error.clone())).unwrap();
        let retained = next.unwrap().unwrap();
        assert_eq!(retained.entries.len(), 1);
        assert_eq!(retained.entries[0].relative_path, "out/result.txt");
        assert_eq!(refresh_error, Some(error.clone()));
        assert!(shell::apply_generation(3, 2, &current, Err(error)).is_none());
    }
}

#[component]
fn ArtifactFile(run: super::client::ProjectRun, file: artifacts::ArtifactFile) -> Element {
    let mut expanded = use_signal(|| false);
    let latest = file.versions.first().cloned();
    let has_earlier = file.versions.len() > 1;
    let path = file.path.clone();
    let name = file.name.clone();
    let dir = file.dir.clone();
    let size = latest
        .as_ref()
        .map(|version| artifacts::bytes(version.size))
        .unwrap_or_default();
    let label = latest
        .as_ref()
        .map(artifacts::version_label)
        .unwrap_or_default();
    let toggle_label = if expanded() {
        format!("Hide earlier versions of {name}")
    } else {
        format!("Show earlier versions of {name}")
    };
    rsx! {
        article { class: "run-outputs-artifact",
            div { class: "run-outputs-artifact-row",
                if has_earlier {
                    button { r#type: "button", aria_label: toggle_label, aria_expanded: expanded(), onclick: move |_| expanded.toggle(), "▸" }
                }
                span { class: "run-outputs-artifact-path", title: "{path}", "{dir}{name}" }
                span { "{label}" }
                span { "{size}" }
                if let Some(latest) = latest.as_ref() {
                    span { "{artifacts::size_delta(latest.delta)}" }
                }
                if let Some(latest) = latest {
                    ArtifactDownload { run: run.clone(), file: file.clone(), version: latest }
                }
            }
            if expanded() {
                ul {
                    for version in file.versions.iter().skip(1) {
                        li {
                            key: "{version.stage_id}:{version.retry}",
                            span { "{artifacts::version_label(version)}" }
                            span { "{artifacts::bytes(version.size)}" }
                            span { "{artifacts::size_delta(version.delta)}" }
                            ArtifactDownload { run: run.clone(), file: file.clone(), version: version.clone() }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ArtifactDownload(
    run: super::client::ProjectRun,
    file: artifacts::ArtifactFile,
    version: artifacts::ArtifactVersion,
) -> Element {
    let url = run.stage_artifact_download(&version.stage_id, &file.path, version.retry);
    let label = artifacts::download_aria_label(&file, &version);
    let name = artifacts::download_name(&file.path);
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let download_url = url.clone();
    let download_name = name.clone();
    let download_run = run.clone();
    rsx! {
        button {
            r#type: "button",
            aria_label: "{label}",
            disabled: busy(),
            onclick: move |_| {
                let url = download_url.clone();
                let name = download_name.clone();
                let run = download_run.clone();
                busy.set(true);
                failure.set(None);
                spawn(async move {
                    let result = match run.bytes(url).await {
                        Ok(bytes) => shell::save_bytes(bytes, &name).await,
                        Err(error) => Err(shell::error_text(&error, "Couldn't download artifact.")),
                    };
                    busy.set(false);
                    if let Err(message) = result {
                        failure.set(Some(message));
                    }
                });
            },
            if failure().is_some() { "Retry" } else { "Download" }
        }
        if busy() {
            span { role: "status", "Downloading" }
        }
        if let Some(message) = failure() {
            span { role: "alert", "{message}" }
        }
    }
}

#[component]
fn DownloadAll(run: super::client::ProjectRun, files: usize, captures: usize) -> Element {
    let url = run.artifact_download();
    let label = artifacts::download_all_aria_label(files, captures);
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let download_url = url.clone();
    let download_run = run.clone();
    rsx! {
        button {
            r#type: "button",
            aria_label: "{label}",
            disabled: busy(),
            onclick: move |_| {
                let url = download_url.clone();
                let run = download_run.clone();
                busy.set(true);
                failure.set(None);
                spawn(async move {
                    let result = match run.bytes(url).await {
                        Ok(bytes) => shell::save_bytes(bytes, "artifacts.zip").await,
                        Err(error) => Err(shell::error_text(&error, "Couldn't download artifacts.")),
                    };
                    busy.set(false);
                    if let Err(message) = result {
                        failure.set(Some(message));
                    }
                });
            },
            if failure().is_some() { "Retry" } else { "Download all" }
        }
        if busy() {
            span { role: "status", "Downloading" }
        }
        if let Some(message) = failure() {
            span { role: "alert", "{message}" }
        }
    }
}
