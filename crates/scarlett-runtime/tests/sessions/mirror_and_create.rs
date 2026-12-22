use scarlett_runtime::sessions::session_create::{
    ConflictOutcome, CreateError, after_unique_violation, attributed_user, branches_to_lookup,
    check_reuse, pick_primary_link, resolve_factory_project, session_branch,
};
use scarlett_runtime::sessions::thread_title_mirror::{TitleCandidate, TitleMirror, rename_needed};

#[test]
fn first_thread_binds_and_its_title_projects() {
    let mut m = TitleMirror::new();
    assert_eq!(
        m.project("t1", Some("  Fix   login ")),
        Some(TitleCandidate {
            thread_id: "t1".into(),
            title: "Fix login".into(),
        })
    );
}

#[test]
fn titles_for_other_threads_are_dropped_after_binding() {
    let mut m = TitleMirror::new();
    m.bind("t1");
    assert!(m.project("t2", Some("other")).is_none());
    assert!(m.is_bound("t1") && !m.is_bound("t2"));
}

#[test]
fn blank_or_missing_title_projects_nothing() {
    let mut m = TitleMirror::new();
    m.bind("t1");
    assert!(m.project("t1", None).is_none());
    assert!(m.project("t1", Some("   ")).is_none());
}

#[test]
fn rename_only_when_row_exists_and_differs() {
    assert!(!rename_needed(None, "x"), "no row: nothing to rename");
    assert!(!rename_needed(Some(Some("x")), "x"));
    assert!(rename_needed(Some(Some("old")), "x"));
    assert!(rename_needed(Some(None), "x"), "null title is replaced");
}

#[test]
fn factory_must_match_connection_when_requested() {
    assert_eq!(resolve_factory_project(None, "f1"), Ok("f1"));
    assert_eq!(resolve_factory_project(Some("f1"), "f1"), Ok("f1"));
    assert_eq!(
        resolve_factory_project(Some("f2"), "f1"),
        Err(CreateError::FactoryMismatch)
    );
}

#[test]
fn reuse_requires_same_factory() {
    assert_eq!(check_reuse("s1", Some("f1"), "f1"), Ok(()));
    assert_eq!(
        check_reuse("s1", Some("f0"), "f1"),
        Err(CreateError::OwnershipMismatch {
            session_id: "s1".into()
        })
    );
    assert_eq!(
        check_reuse("s1", None, "f1"),
        Err(CreateError::OwnershipMismatch {
            session_id: "s1".into()
        })
    );
}

#[test]
fn unique_violation_reuses_matching_reread_row() {
    assert_eq!(
        after_unique_violation("b", "f1", Some(("s1", Some("f1"))), None),
        Ok(ConflictOutcome::Reuse)
    );
}

#[test]
fn unique_violation_refuses_reread_from_other_factory() {
    assert_eq!(
        after_unique_violation("b", "f1", Some(("s1", Some("f0"))), None),
        Err(CreateError::OwnershipMismatch {
            session_id: "s1".into()
        })
    );
}

#[test]
fn unique_violation_reports_held_branch_then_propagates() {
    assert_eq!(
        after_unique_violation("b", "f1", None, Some("s9")),
        Err(CreateError::BranchHeld {
            branch: "b".into(),
            session_id: "s9".into()
        })
    );
    assert_eq!(
        after_unique_violation("b", "f1", None, None),
        Ok(ConflictOutcome::Propagate)
    );
}

#[test]
fn lookup_order_and_branch_choice_for_legacy_work_items() {
    assert_eq!(
        branches_to_lookup("factory/issue-12-abc"),
        vec!["factory/issue-12-abc", "factory/issue-12"]
    );
    assert!(branches_to_lookup("main").is_empty());
    assert_eq!(
        session_branch("factory/issue-12-abc", Some("factory/issue-12")),
        "factory/issue-12"
    );
    assert_eq!(
        session_branch("factory/issue-12-abc", None),
        "factory/issue-12-abc"
    );
}

#[test]
fn attribution_prefers_named_user() {
    assert_eq!(attributed_user(Some("u2"), "u1"), "u2");
    assert_eq!(attributed_user(None, "u1"), "u1");
}

#[test]
fn primary_link_is_first_or_requested() {
    let links = vec![("l1", "a"), ("l2", "b")];
    assert_eq!(
        pick_primary_link(&links, None, |l| l.0).map(|l| l.0),
        Some("l1")
    );
    assert_eq!(
        pick_primary_link(&links, Some("l2"), |l| l.0).map(|l| l.0),
        Some("l2")
    );
    assert!(pick_primary_link(&links, Some("l9"), |l| l.0).is_none());
    let empty: Vec<(&str, &str)> = Vec::new();
    assert!(pick_primary_link(&empty, None, |l| l.0).is_none());
}
