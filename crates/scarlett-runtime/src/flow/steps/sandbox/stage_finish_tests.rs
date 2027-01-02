use super::*;

fn capture_fixture(root: &Path) -> (Files, bool) {
    let (files, warning, _) = scan(&File::open(root).unwrap(), &patterns(&["*.dat".into()]).unwrap()).unwrap();
    (files, warning)
}

#[test]
fn checkpoint_capture_enforces_inclusive_file_and_total_budgets() {
    let root = tempfile::tempdir().unwrap();
    for (name, size) in [("a.dat", MAX_FILE_BYTES), ("b.dat", MAX_FILE_BYTES),
        ("c.dat", MAX_FILE_BYTES + 1), ("d.dat", 1)] {
        File::create(root.path().join(name)).unwrap().set_len(size).unwrap();
    }
    let (capture, warning) = capture_fixture(root.path());
    let files: Vec<_> = capture.iter().map(|(path, bytes)| (path.as_str(), bytes.len())).collect();
    assert_eq!(files, vec![("d.dat", 1), ("a.dat", MAX_FILE_BYTES as usize)]);
    assert!(!warning);

    let root = tempfile::tempdir().unwrap();
    for name in ["a.dat", "b.dat"] {
        File::create(root.path().join(name)).unwrap().set_len(MAX_FILE_BYTES).unwrap();
    }
    let (capture, _) = capture_fixture(root.path());
    assert_eq!(capture.len(), 2);
    assert_eq!(capture.iter().map(|(_, bytes)| bytes.len()).sum::<usize>(), MAX_BYTES as usize);

    let root = tempfile::tempdir().unwrap();
    File::create(root.path().join("oversized.dat")).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    let (capture, warning) = capture_fixture(root.path());
    assert!(capture.is_empty());
    assert!(warning);

    let root = tempfile::tempdir().unwrap();
    for index in 0..=MAX_FILES {
        File::create(root.path().join(format!("{index:03}.dat"))).unwrap();
    }
    let (capture, _) = capture_fixture(root.path());
    assert_eq!(capture.len(), MAX_FILES);
    assert_eq!(capture.first().unwrap().0, "000.dat");
    assert_eq!(capture.last().unwrap().0, "255.dat");
}

#[test]
fn oversized_only_artifacts_warn_once_and_disabled_or_unmatched_stay_quiet() {
    let root = tempfile::tempdir().unwrap();
    for name in ["first.dat", "second.dat"] {
        File::create(root.path().join(name)).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    }
    let pinned = File::open(root.path()).unwrap();
    for (selection, expected) in [(vec!["*.dat".into()], true), (vec!["*.txt".into()], false), (vec![], false)] {
        let (files, warning, _) = scan(&pinned, &patterns(&selection).unwrap()).unwrap();
        assert!(files.is_empty());
        assert_eq!(warning, expected);
    }
    std::fs::write(root.path().join("small.dat"), b"result").unwrap();
    let (files, warning) = capture_fixture(root.path());
    assert_eq!(files, vec![("small.dat".to_owned(), b"result".to_vec())]);
    assert!(!warning);
}
