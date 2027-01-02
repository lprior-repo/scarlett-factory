use super::super::client::{Artifact, Stage};

pub fn is_visible_stage(node_slug: &str) -> bool {
    !matches!(node_slug, "start" | "exit")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactVersion {
    pub stage_id: String,
    pub stage_label: String,
    pub retry: u32,
    pub size: u64,
    pub delta: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactFile {
    pub path: String,
    pub dir: String,
    pub name: String,
    pub versions: Vec<ArtifactVersion>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtifactSummary {
    pub files: usize,
    pub captures: usize,
    pub latest_bytes: u64,
    pub stored_bytes: u64,
}

pub fn split_path(path: &str) -> (String, String) {
    match path.rfind('/') {
        Some(index) => (path[..=index].to_owned(), path[index + 1..].to_owned()),
        None => (String::new(), path.to_owned()),
    }
}

pub fn group_by_file(entries: &[Artifact], stages: &[Stage]) -> Vec<ArtifactFile> {
    let mut order = std::collections::HashMap::new();
    let mut stage_labels = std::collections::HashMap::new();
    for (index, stage) in stages.iter().enumerate() {
        order.insert(stage.id.as_str(), index);
        stage_labels.insert(stage.id.as_str(), stage.label());
    }
    let mut by_path: std::collections::HashMap<&str, Vec<ArtifactVersion>> =
        std::collections::HashMap::new();
    for entry in entries {
        if !is_visible_stage(&entry.node_slug) {
            continue;
        }
        let label = stage_labels
            .get(entry.stage_id.as_str())
            .cloned()
            .unwrap_or_else(|| entry.node_slug.clone());
        by_path
            .entry(&entry.relative_path)
            .or_default()
            .push(ArtifactVersion {
                stage_id: entry.stage_id.clone(),
                stage_label: label,
                retry: entry.retry,
                size: entry.size,
                delta: None,
            });
    }
    let stage_order = |version: &ArtifactVersion| {
        order
            .get(version.stage_id.as_str())
            .copied()
            .map(|index| index as i64)
            .unwrap_or(-1)
    };
    let mut files = Vec::new();
    for (path, mut versions) in by_path {
        versions.sort_by(|a, b| {
            stage_order(a)
                .cmp(&stage_order(b))
                .then(a.retry.cmp(&b.retry))
                .then(a.stage_id.cmp(&b.stage_id))
        });
        let sizes = versions
            .iter()
            .map(|version| version.size)
            .collect::<Vec<_>>();
        for (index, version) in versions.iter_mut().enumerate() {
            version.delta = (index > 0).then(|| sizes[index] as i64 - sizes[index - 1] as i64);
        }
        versions.reverse();
        let latest_order = versions.first().map(stage_order).unwrap_or(-1);
        let (dir, name) = split_path(path);
        files.push((
            latest_order,
            ArtifactFile {
                path: path.to_owned(),
                dir,
                name,
                versions,
            },
        ));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.path.cmp(&b.1.path)));
    files.into_iter().map(|(_, file)| file).collect()
}

pub fn summarize(files: &[ArtifactFile]) -> ArtifactSummary {
    let mut summary = ArtifactSummary {
        files: files.len(),
        ..ArtifactSummary::default()
    };
    for file in files {
        summary.captures += file.versions.len();
        summary.latest_bytes += file
            .versions
            .first()
            .map(|version| version.size)
            .unwrap_or(0);
        for version in &file.versions {
            summary.stored_bytes += version.size;
        }
    }
    summary
}

pub fn size_delta(delta: Option<i64>) -> String {
    match delta {
        None => "first".to_owned(),
        Some(delta) if delta < 0 => format!("−{}", bytes(delta.unsigned_abs())),
        Some(delta) => format!("+{}", bytes(delta as u64)),
    }
}

pub fn header(summary: &ArtifactSummary) -> String {
    let files = if summary.files == 1 { "file" } else { "files" };
    let mut header = format!("{} {files}", summary.files);
    if summary.captures > summary.files {
        let versions = if summary.captures == 1 {
            "version"
        } else {
            "versions"
        };
        header.push_str(&format!(" · {} {versions}", summary.captures));
    }
    header
}

pub fn byte_summary(summary: &ArtifactSummary) -> String {
    if summary.captures > summary.files {
        format!(
            "{} latest · {} stored",
            bytes(summary.latest_bytes),
            bytes(summary.stored_bytes)
        )
    } else {
        format!("{} total", bytes(summary.latest_bytes))
    }
}

pub fn attempt_label(version: &ArtifactVersion) -> Option<String> {
    (version.retry > 1).then(|| format!("attempt {}", version.retry))
}

pub fn version_label(version: &ArtifactVersion) -> String {
    match attempt_label(version) {
        Some(attempt) => format!("{} · {attempt}", version.stage_label),
        None => version.stage_label.clone(),
    }
}

pub fn download_all_aria_label(files: usize, captures: usize) -> String {
    let file_noun = if files == 1 { "file" } else { "files" };
    let capture_noun = if captures == 1 {
        "artifact"
    } else {
        "artifacts"
    };
    if files == captures {
        format!("Download all {files} {capture_noun} as a ZIP file")
    } else {
        format!("Download all {captures} {capture_noun} across {files} {file_noun} as a ZIP file")
    }
}

pub fn download_aria_label(file: &ArtifactFile, version: &ArtifactVersion) -> String {
    match attempt_label(version) {
        Some(attempt) => format!(
            "Download {} from {}, {attempt}",
            file.name, version.stage_label
        ),
        None => format!("Download {} from {}", file.name, version.stage_label),
    }
}

pub fn download_all_aria_label(files: usize) -> String {
    let noun = if files == 1 { "artifact" } else { "artifacts" };
    format!("Download all {files} {noun} as a ZIP file")
}

pub fn download_name(path: &str) -> String {
    split_path(path).1
}
pub fn bytes(size: u64) -> String {
    const UNITS: [(&str, f64); 5] = [
        ("B", 1.0),
        ("KB", 1024.0),
        ("MB", 1024.0 * 1024.0),
        ("GB", 1024.0 * 1024.0 * 1024.0),
        ("TB", 1024.0 * 1024.0 * 1024.0 * 1024.0),
    ];
    let mut selected = UNITS[0];
    for unit in UNITS {
        selected = unit;
        if (size as f64) < unit.1 * 1024.0 {
            break;
        }
    }
    let value = size as f64 / selected.1;
    if selected.0 == "B" {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", selected.0)
    }
}

pub fn empty_copy() -> (&'static str, &'static str) {
    (
        "No artifacts captured",
        "No files were captured. Check the run’s Events for capture notices.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(stage: &str, slug: &str, retry: u32, path: &str, size: u64) -> Artifact {
        Artifact {
            stage_id: stage.into(),
            node_slug: slug.into(),
            retry,
            relative_path: path.into(),
            size,
        }
    }

    fn stage(id: &str, name: &str) -> Stage {
        Stage {
            id: id.into(),
            name: name.into(),
            handler: "command".into(),
            status: "completed".into(),
            node_id: id.into(),
            visit: 1,
            wall_time_ms: None,
            started_at: None,
            usage: serde_json::Value::Null,
        }
    }

    #[test]
    fn artifacts_group_by_path_with_newest_first_versions_and_deltas() {
        let stages = vec![stage("build@1", "Build"), stage("test@1", "Test")];
        let entries = vec![
            artifact("build@1", "build", 0, "out/a.txt", 10),
            artifact("test@1", "test", 0, "out/a.txt", 25),
            artifact("build@1", "build", 0, "out/b.txt", 5),
            artifact("start", "start", 0, "existing.txt", 99),
        ];
        let files = group_by_file(&entries, &stages);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "out/a.txt");
        assert_eq!(files[0].dir, "out/");
        assert_eq!(files[0].name, "a.txt");
        assert_eq!(files[0].versions.len(), 2);
        assert_eq!(files[0].versions[0].stage_label, "Test");
        assert_eq!(files[0].versions[0].delta, Some(15));
        assert_eq!(files[0].versions[1].delta, None);
        assert!(!files.iter().any(|file| file.path == "existing.txt"));
    }

    #[test]
    fn summary_counts_latest_and_stored_bytes() {
        let stages = vec![stage("build@1", "Build")];
        let files = group_by_file(
            &[
                artifact("build@1", "build", 0, "a", 10),
                artifact("build@1", "build", 1, "a", 20),
            ],
            &stages,
        );
        let summary = summarize(&files);
        assert_eq!(summary.files, 1);
        assert_eq!(summary.captures, 2);
        assert_eq!(summary.latest_bytes, 20);
        assert_eq!(summary.stored_bytes, 30);
        assert!(summary.captures > summary.files);
        assert_eq!(size_delta(Some(15)), "+15 B");
        assert_eq!(size_delta(Some(-5)), "−5 B");
        assert_eq!(size_delta(None), "first");
        assert_eq!(version_label(&files[0].versions[1]), "Build");
        let retry = group_by_file(&[artifact("build@1", "build", 2, "a", 20)], &stages);
        assert_eq!(version_label(&retry[0].versions[0]), "Build · attempt 2");
        assert_eq!(
            download_aria_label(&retry[0], &retry[0].versions[0]),
            "Download a from Build, attempt 2"
        );
        assert_eq!(
            download_aria_label(&files[0], &files[0].versions[0]),
            "Download a from Build"
        );
        assert_eq!(
            download_all_aria_label(1),
            "Download all 1 artifact as a ZIP file"
        );
        assert_eq!(
            download_all_aria_label(3),
            "Download all 3 artifacts as a ZIP file"
        );
        assert_eq!(header(&summary), "1 file · 2 versions");
        assert_eq!(byte_summary(&summary), "20 B latest · 30 B stored");
    }

    #[test]
    fn control_nodes_are_filtered_by_node_slug_and_copy_matches_upstream() {
        assert!(!is_visible_stage("start"));
        assert!(!is_visible_stage("exit"));
        assert!(is_visible_stage("build"));
        assert_eq!(split_path("a.txt"), (String::new(), "a.txt".into()));
        assert_eq!(bytes(1024), "1.0 KB");
        assert_eq!(empty_copy().0, "No artifacts captured");
        assert!(empty_copy().1.contains("Events"));
    }
}
