use super::*;
use crate::api_runs::stage_checkpoints::StageAttempt;
use std::os::unix::fs::PermissionsExt;

async fn capture_fixture(root: &Path) -> Capture {
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    git_materializer::initialize_empty(root).await.unwrap();
    let run_id = Uuid::new_v4();
    let workspace = RunWorkspace {
        org: "org".into(), project: "project".into(),
        branch: git_materializer::run_branch(run_id),
        includes: patterns(&["*.dat".into()]).unwrap(),
    };
    workspace.capture(root, &File::open(root).unwrap(), "stage".into(), StageAttempt {
        run_id, execution: 0, firing: 0, attempt: 0,
    }).await.unwrap()
}

#[tokio::test]
async fn checkpoint_capture_enforces_inclusive_file_and_total_budgets() {
    let root = tempfile::tempdir().unwrap();
    for (name, size) in [("a.dat", MAX_FILE_BYTES), ("b.dat", MAX_FILE_BYTES),
        ("c.dat", MAX_FILE_BYTES + 1), ("d.dat", 1)] {
        File::create(root.path().join(name)).unwrap().set_len(size).unwrap();
    }
    let capture = capture_fixture(root.path()).await;
    let files: Vec<_> = capture.files.iter().map(|(path, bytes)| (path.as_str(), bytes.len())).collect();
    assert_eq!(files, vec![("d.dat", 1), ("a.dat", MAX_FILE_BYTES as usize)]);
    assert!(!capture.artifact_warning);

    let root = tempfile::tempdir().unwrap();
    for index in 0..=MAX_FILES {
        File::create(root.path().join(format!("{index:03}.dat"))).unwrap();
    }
    let capture = capture_fixture(root.path()).await;
    assert_eq!(capture.files.len(), MAX_FILES);
    assert_eq!(capture.files.first().unwrap().0, "000.dat");
    assert_eq!(capture.files.last().unwrap().0, "255.dat");
}
