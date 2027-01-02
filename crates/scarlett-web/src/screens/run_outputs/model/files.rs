use std::collections::BTreeMap;

use super::super::client::{Commit, FilesMeta, Scope, Selection};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitOption {
    pub sha: String,
    pub from_sha: Option<String>,
    pub label: String,
    pub title: String,
}

pub fn commit_options(commits: &[Commit]) -> Vec<CommitOption> {
    let mut visits: BTreeMap<String, u32> = BTreeMap::new();
    commits
        .iter()
        .map(|commit| {
            let stage = generated_stage(&commit.subject);
            let label = match &stage {
                Some(stage) => {
                    let visit = visits.entry(stage.clone()).or_default();
                    *visit += 1;
                    format!("{stage}@{visit}")
                }
                None => commit.subject.clone(),
            };
            let label = if label.is_empty() {
                commit.short_sha.clone()
            } else {
                label
            };
            CommitOption {
                sha: commit.sha.clone(),
                from_sha: commit.parents.first().map(|parent| parent.sha.clone()),
                label,
                title: format!("{} {}", commit.short_sha, commit.subject)
                    .trim()
                    .to_owned(),
            }
        })
        .collect()
}

pub fn generated_stage(subject: &str) -> Option<String> {
    let tail = subject.strip_prefix("run_api(")?;
    let close = tail.find(')')?;
    if close == 0 || !tail[close + 1..].starts_with(':') {
        return None;
    }
    let message = tail[close + 1..].trim_start();
    let message = message.strip_prefix(':').unwrap_or(message).trim_start();
    let open = message.rfind(" (")?;
    if !message.ends_with(')')
        || open == 0
        || message[open + 2..message.len() - 1].is_empty()
        || message[open + 2..message.len() - 1].contains(')')
    {
        return None;
    }
    Some(message[..open].trim().to_owned()).filter(|stage| !stage.is_empty())
}

pub fn commit_picker_visible(meta: &FilesMeta) -> bool {
    meta.source == "sandbox"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefreshControl {
    pub disabled: bool,
    pub title: &'static str,
}

pub fn refresh_control(refreshing: bool, up_to_date: bool) -> RefreshControl {
    RefreshControl {
        disabled: refreshing,
        title: if refreshing {
            "Refreshing"
        } else if up_to_date {
            "Up to date"
        } else {
            "Refresh"
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading(u8, String),
    Paragraph(String),
    Code(String),
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownInline {
    Text(String),
    Code(String),
}

pub fn markdown_inline(text: &str) -> Vec<MarkdownInline> {
    let mut result = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else {
            break;
        };
        if open > 0 {
            result.push(MarkdownInline::Text(rest[..open].to_owned()));
        }
        result.push(MarkdownInline::Code(after[..close].to_owned()));
        rest = &after[close + 1..];
    }
    if !rest.is_empty() {
        result.push(MarkdownInline::Text(rest.to_owned()));
    }
    result
}

pub fn markdown_blocks(source: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut paragraph = Vec::new();
    let mut list = Vec::new();
    let mut code = Vec::new();
    let mut fenced = false;
    let flush_paragraph = |blocks: &mut Vec<MarkdownBlock>, paragraph: &mut Vec<String>| {
        if !paragraph.is_empty() {
            blocks.push(MarkdownBlock::Paragraph(paragraph.join(" ")));
            paragraph.clear();
        }
    };
    let flush_list = |blocks: &mut Vec<MarkdownBlock>, list: &mut Vec<String>| {
        if !list.is_empty() {
            blocks.push(MarkdownBlock::List(std::mem::take(list)));
        }
    };
    for line in source.lines() {
        if let Some(language) = line.strip_prefix("```") {
            let _ = language;
            if fenced {
                blocks.push(MarkdownBlock::Code(std::mem::take(&mut code).join("\n")));
                fenced = false;
            } else {
                flush_paragraph(&mut blocks, &mut paragraph);
                flush_list(&mut blocks, &mut list);
                fenced = true;
            }
            continue;
        }
        if fenced {
            code.push(line.to_owned());
            continue;
        }
        if line.trim().is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_list(&mut blocks, &mut list);
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            flush_paragraph(&mut blocks, &mut paragraph);
            list.push(item.to_owned());
            continue;
        }
        flush_list(&mut blocks, &mut list);
        let heading = line
            .chars()
            .take_while(|character| *character == '#')
            .count();
        if (1..=6).contains(&heading) && line.as_bytes().get(heading) == Some(&b' ') {
            flush_paragraph(&mut blocks, &mut paragraph);
            blocks.push(MarkdownBlock::Heading(
                heading as u8,
                line[heading + 1..].trim().to_owned(),
            ));
        } else {
            paragraph.push(line.trim().to_owned());
        }
    }
    if fenced {
        blocks.push(MarkdownBlock::Code(code.join("\n")));
    }
    flush_paragraph(&mut blocks, &mut paragraph);
    flush_list(&mut blocks, &mut list);
    blocks
}

pub fn selection_for(scope: Scope, commit: Option<&CommitOption>, source: &str) -> Selection {
    match commit.filter(|_| source == "sandbox") {
        Some(commit) => Selection::Range(
            commit.from_sha.clone().unwrap_or_default(),
            commit.sha.clone(),
        ),
        None => Selection::Scope(scope),
    }
}

pub fn empty_kind(run_status: Option<&str>, total_changed: u64, degraded: bool) -> &'static str {
    let Some(status) = run_status else {
        return "unknown";
    };
    match status.to_ascii_lowercase().as_str() {
        "submitted" | "pending" | "runnable" | "starting" => "starting",
        "running" | "blocked" | "paused" => "no_changes",
        "failed" | "dead" => {
            if degraded {
                "unknown"
            } else {
                "failed_before_checkpoint"
            }
        }
        "succeeded" | "removing" | "archived" => {
            if degraded {
                "unknown"
            } else if total_changed > 0 {
                "diff_lost"
            } else {
                "no_changes"
            }
        }
        _ => "unknown",
    }
}

pub fn empty_copy(kind: &str) -> &'static str {
    match kind {
        "starting" => "Run is still starting. Files will appear once it begins.",
        "no_changes" => "This run didn't change any files.",
        "failed_before_checkpoint" => "This run failed before capturing any changes.",
        "diff_lost" => {
            "The diff for this run is no longer available. If you expect files here, please report it."
        }
        _ => "The diff for this run is not available right now.",
    }
}

pub fn placeholder(
    sensitive: bool,
    binary: bool,
    change_kind: Option<&str>,
    truncated: bool,
    truncation_reason: Option<&str>,
) -> Option<&'static str> {
    if sensitive {
        Some("sensitive: contents omitted")
    } else if binary {
        Some("binary: not shown inline")
    } else if change_kind == Some("symlink") {
        Some("symlink")
    } else if change_kind == Some("submodule") {
        Some("submodule")
    } else if truncated {
        Some(if truncation_reason == Some("budget_exhausted") {
            "omitted — too many files changed"
        } else {
            "too large to render inline"
        })
    } else {
        None
    }
}

pub fn degraded_copy(reason: Option<&str>) -> Option<&'static str> {
    match reason {
        Some("sandbox_gone") => None,
        Some("provider_unsupported") => Some(
            "Live diff isn't supported for this sandbox provider. Showing the patch captured at the last checkpoint.",
        ),
        _ => Some(
            "Couldn't reach this run's sandbox. Showing the patch captured at the last checkpoint — refresh to try again.",
        ),
    }
}

pub fn file_error(status: Option<u16>, request_id: Option<&str>) -> String {
    match status {
        Some(401 | 403) => "You don't have access to this run's files.".to_owned(),
        Some(429 | 503) => "The diff service is temporarily unavailable.".to_owned(),
        Some(status) if status >= 500 => match request_id {
            Some(id) => format!(
                "Something went wrong. Request ID: {id}. Please contact support if this persists."
            ),
            None => "Something went wrong. Please contact support if this persists.".to_owned(),
        },
        Some(status) => format!("Couldn't load files ({status})."),
        None => "Couldn't load files.".to_owned(),
    }
}

pub fn markdown_previewable(
    change_kind: Option<&str>,
    path: &str,
    has_contents: bool,
    has_placeholder: bool,
) -> bool {
    change_kind != Some("deleted")
        && path.to_ascii_lowercase().ends_with(".md")
        && has_contents
        && !has_placeholder
}

pub fn relative_age(seconds: u64) -> String {
    if seconds < 5 {
        "just now".to_owned()
    } else if seconds < 60 {
        format!("{seconds}s ago")
    } else if seconds < 3600 {
        format!("{}m ago", seconds / 60)
    } else if seconds < 86400 {
        format!("{}h ago", seconds / 3600)
    } else {
        format!("{}d ago", seconds / 86400)
    }
}

pub fn freshness(
    meta: &FilesMeta,
    captured_seconds: Option<u64>,
    fetched_seconds: Option<u64>,
) -> Option<String> {
    let captured = captured_seconds.map(|seconds| format!("Captured {}", relative_age(seconds)));
    let fetched = fetched_seconds.map(|seconds| format!("Fetched {}", relative_age(seconds)));
    let time = if meta.degraded {
        match (captured, fetched) {
            (Some(captured), Some(fetched)) => Some(format!("{captured} · {fetched}")),
            (Some(captured), None) => Some(captured),
            (None, Some(fetched)) => Some(fetched),
            (None, None) => None,
        }
    } else {
        captured.or(fetched)
    };
    let short_sha = meta.to_sha.as_deref().map(|sha| &sha[..sha.len().min(7)]);
    match (time, short_sha) {
        (Some(time), Some(sha)) => Some(format!("{time} · {sha}")),
        (Some(time), None) => Some(time),
        (None, Some(sha)) => Some(sha.to_owned()),
        (None, None) => None,
    }
}

pub fn next_file_index(
    key: &str,
    current: Option<usize>,
    len: usize,
    editable: bool,
    modified: bool,
) -> Option<usize> {
    if len == 0 || editable || modified {
        return None;
    }
    match (key, current) {
        ("j" | "k", None) => Some(0),
        ("j", Some(current)) => (current + 1 < len).then_some(current + 1),
        ("k", Some(current)) => current.checked_sub(1),
        _ => None,
    }
}

pub fn empty_transition_toast(previous: u64, current: u64) -> Option<&'static str> {
    (previous > 0 && current == 0).then_some("No changes in this run.")
}

pub fn deep_link_toast(path: &str, found: bool) -> Option<String> {
    (!found).then(|| format!("File {path} is not in this run."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::run_outputs::client::{CommitParent, DiffStats};

    fn commit(sha: &str, subject: &str) -> Commit {
        Commit {
            sha: sha.to_owned(),
            short_sha: sha[..7].to_owned(),
            subject: subject.to_owned(),
            parents: vec![CommitParent {
                sha: format!("parent-{sha}"),
            }],
        }
    }

    #[test]
    fn generated_commits_get_visit_labels_and_plain_subjects_survive() {
        let options = commit_options(&[
            commit("aaaaaaaa1", "run_api(verify): check output (abc)"),
            commit("bbbbbbbb2", "hand written subject"),
            commit("cccccccc3", "run_api(verify): check output (def)"),
        ]);
        assert_eq!(options[0].label, "check output@1");
        assert_eq!(options[1].label, "hand written subject");
        assert_eq!(options[2].label, "check output@2");
        assert_eq!(generated_stage("run_api(verify): missing suffix"), None);
        assert_eq!(generated_stage("run_api(): empty stage (abc)"), None);
        assert_eq!(
            generated_stage("run_api(verify):   spaced message   (abc)").as_deref(),
            Some("spaced message")
        );
        assert_eq!(generated_stage("run_api(verify): no suffix"), None);
        assert_eq!(generated_stage("run_api(verify): message ()"), None);
        assert_eq!(options[0].from_sha.as_deref(), Some("parent-aaaaaaaa1"));
        assert_eq!(
            selection_for(Scope::Committed, Some(&options[0]), "sandbox"),
            Selection::Range("parent-aaaaaaaa1".into(), "aaaaaaaa1".into())
        );
        assert_eq!(
            selection_for(Scope::All, None, "sandbox"),
            Selection::Scope(Scope::All)
        );
        assert_eq!(
            selection_for(Scope::Committed, Some(&options[0]), "checkpoint"),
            Selection::Scope(Scope::Committed)
        );
    }

    #[test]
    fn running_empty_state_is_always_no_changes() {
        assert_eq!(empty_kind(Some("running"), 0, false), "no_changes");
        assert_eq!(empty_kind(Some("running"), 9, false), "no_changes");
        assert_eq!(empty_kind(Some("blocked"), 0, false), "no_changes");
        assert_eq!(empty_kind(Some("starting"), 0, false), "starting");
        assert_eq!(
            empty_kind(Some("failed"), 0, false),
            "failed_before_checkpoint"
        );
        assert_eq!(empty_kind(Some("failed"), 0, true), "unknown");
        assert_eq!(empty_kind(Some("succeeded"), 3, false), "diff_lost");
        assert_eq!(empty_kind(Some("succeeded"), 0, false), "no_changes");
        assert_eq!(empty_kind(None, 0, false), "unknown");
    }

    #[test]
    fn placeholder_priority_matches_upstream() {
        assert_eq!(
            placeholder(true, true, Some("symlink"), true, None),
            Some("sensitive: contents omitted")
        );
        assert_eq!(
            placeholder(false, true, Some("symlink"), true, None),
            Some("binary: not shown inline")
        );
        assert_eq!(
            placeholder(false, false, Some("symlink"), true, None),
            Some("symlink")
        );
        assert_eq!(
            placeholder(false, false, Some("submodule"), false, None),
            Some("submodule")
        );
        assert_eq!(
            placeholder(false, false, None, true, Some("budget_exhausted")),
            Some("omitted — too many files changed")
        );
        assert_eq!(
            placeholder(false, false, None, true, Some("file_too_large")),
            Some("too large to render inline")
        );
        assert_eq!(placeholder(false, false, None, false, None), None);
    }

    #[test]
    fn file_errors_cover_access_retry_and_request_id() {
        assert_eq!(
            file_error(Some(403), None),
            "You don't have access to this run's files."
        );
        assert_eq!(
            file_error(Some(503), None),
            "The diff service is temporarily unavailable."
        );
        assert_eq!(
            file_error(Some(500), Some("R1")),
            "Something went wrong. Request ID: R1. Please contact support if this persists."
        );
        assert_eq!(file_error(Some(400), None), "Couldn't load files (400).");
    }

    #[test]
    fn degraded_copy_and_markdown_rules_match_upstream() {
        assert_eq!(degraded_copy(Some("sandbox_gone")), None);
        assert!(degraded_copy(None).unwrap().contains("Couldn't reach"));
        assert!(
            degraded_copy(Some("provider_unsupported"))
                .unwrap()
                .contains("isn't supported")
        );
        assert!(
            degraded_copy(Some("sandbox_unreachable"))
                .unwrap()
                .contains("Couldn't reach this run's sandbox")
        );
        assert!(markdown_previewable(None, "README.MD", true, false));
        assert!(!markdown_previewable(
            Some("deleted"),
            "README.md",
            true,
            false
        ));
        assert!(!markdown_previewable(None, "README.md", false, false));
        assert!(!markdown_previewable(None, "README.md", true, true));
        assert!(!markdown_previewable(None, "main.rs", true, false));
    }

    #[test]
    fn refresh_and_commit_controls_follow_loading_and_sandbox_state() {
        assert!(!refresh_control(false, true).disabled);
        assert_eq!(refresh_control(false, true).title, "Up to date");
        assert!(refresh_control(true, false).disabled);
        let meta = FilesMeta {
            source: "sandbox".to_owned(),
            scope: "committed".to_owned(),
            truncated: false,
            total_changed: 0,
            stats: DiffStats {
                additions: 0,
                deletions: 0,
            },
            to_sha: None,
            to_sha_committed_at: None,
            degraded: false,
            degraded_reason: None,
            files_omitted_by_budget: 0,
        };
        assert!(commit_picker_visible(&meta));
        assert!(!commit_picker_visible(&FilesMeta {
            source: "checkpoint".to_owned(),
            ..meta
        }));
    }

    #[test]
    fn markdown_renders_blocks_and_inline_code_as_text_nodes() {
        assert_eq!(
            markdown_blocks(
                "# Title\n\nHello `world`.\n\n- one\n- two\n\n```rust\nfn main() {}\n```"
            ),
            vec![
                MarkdownBlock::Heading(1, "Title".to_owned()),
                MarkdownBlock::Paragraph("Hello `world`.".to_owned()),
                MarkdownBlock::List(vec!["one".to_owned(), "two".to_owned()]),
                MarkdownBlock::Code("fn main() {}".to_owned()),
            ]
        );
        assert_eq!(
            markdown_inline("Hello `world`."),
            vec![
                MarkdownInline::Text("Hello ".to_owned()),
                MarkdownInline::Code("world".to_owned()),
                MarkdownInline::Text(".".to_owned()),
            ]
        );
        assert_eq!(
            markdown_inline("literal ` marker"),
            vec![MarkdownInline::Text("literal ` marker".to_owned())]
        );
    }

    #[test]
    fn keyboard_navigation_ignores_editing_and_modifiers() {
        assert_eq!(next_file_index("j", None, 3, false, false), Some(0));
        assert_eq!(next_file_index("k", None, 3, false, false), Some(0));
        assert_eq!(next_file_index("j", Some(0), 3, false, false), Some(1));
        assert_eq!(next_file_index("j", Some(2), 3, false, false), None);
        assert_eq!(next_file_index("k", Some(0), 3, false, false), None);
        assert_eq!(next_file_index("k", Some(2), 3, false, false), Some(1));
        assert_eq!(next_file_index("j", Some(0), 3, true, false), None);
        assert_eq!(next_file_index("j", Some(0), 3, false, true), None);
        assert_eq!(next_file_index("Enter", Some(0), 3, false, false), None);
        assert_eq!(next_file_index("j", None, 0, false, false), None);
    }

    #[test]
    fn freshness_and_toasts_match_upstream_wording() {
        let meta = FilesMeta {
            source: "sandbox".to_owned(),
            scope: "committed".to_owned(),
            truncated: false,
            total_changed: 0,
            stats: DiffStats {
                additions: 0,
                deletions: 0,
            },
            to_sha: Some("abcdef123456".to_owned()),
            to_sha_committed_at: Some("now".to_owned()),
            degraded: false,
            degraded_reason: None,
            files_omitted_by_budget: 0,
        };
        assert_eq!(
            freshness(&meta, None, Some(2)).as_deref(),
            Some("Fetched just now · abcdef1")
        );
        assert_eq!(
            freshness(&meta, Some(120), Some(30)).as_deref(),
            Some("Captured 2m ago · abcdef1")
        );
        let degraded = FilesMeta {
            degraded: true,
            ..meta.clone()
        };
        assert_eq!(
            freshness(&degraded, Some(120), Some(30)).as_deref(),
            Some("Captured 2m ago · Fetched 30s ago · abcdef1")
        );
        let unknown = FilesMeta {
            to_sha: None,
            to_sha_committed_at: None,
            ..meta
        };
        assert_eq!(freshness(&unknown, None, None), None);
        assert_eq!(
            empty_transition_toast(2, 0),
            Some("No changes in this run.")
        );
        assert_eq!(empty_transition_toast(0, 0), None);
        assert_eq!(
            deep_link_toast("a.rs", false).as_deref(),
            Some("File a.rs is not in this run.")
        );
        assert_eq!(deep_link_toast("a.rs", true), None);
        assert_eq!(relative_age(0), "just now");
        assert_eq!(relative_age(30), "30s ago");
        assert_eq!(relative_age(7200), "2h ago");
        assert_eq!(relative_age(172800), "2d ago");
    }
}
