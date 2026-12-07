use mastra_sessions::memory_resource::{
    is_worker_session, list_factory_session_threads, session_stamp_counts, session_threads_to_move,
    user_session_resource_for,
};
use mastra_sessions::thread_stamp::{STAMP_KEY, StampWrite, stamp_for_event};
use mastra_sessions::{SessionIdentity, Thread, Visibility};

fn session(visibility: Visibility) -> SessionIdentity {
    SessionIdentity {
        session_id: "s1".into(),
        user_id: "u1".into(),
        factory_project_id: Some("f1".into()),
        branch: None,
        origin_session_id: None,
        visibility,
    }
}

fn thread(id: &str, resource: &str) -> Thread {
    Thread {
        id: id.into(),
        resource_id: Some(resource.into()),
        updated_at_ms: 0,
    }
}

#[test]
fn thread_stamp_is_written_only_for_thread_created() {
    assert_eq!(
        stamp_for_event("thread_created", "t9", "s1"),
        Some(StampWrite {
            thread_id: "t9".into(),
            key: STAMP_KEY,
            value: "s1".into(),
        })
    );
    assert!(stamp_for_event("thread_title_updated", "t9", "s1").is_none());
}

#[test]
fn resource_is_factory_only_when_org_and_factory_present() {
    assert_eq!(
        user_session_resource_for(&session(Visibility::Org), Visibility::Org),
        "f1"
    );
    assert_eq!(
        user_session_resource_for(&session(Visibility::Org), Visibility::Private),
        "u1"
    );
    let mut no_factory = session(Visibility::Org);
    no_factory.factory_project_id = None;
    assert_eq!(
        user_session_resource_for(&no_factory, Visibility::Org),
        "u1"
    );
}

#[test]
fn private_session_stamp_never_counts_on_factory_resource() {
    let private = session(Visibility::Private);
    assert!(!session_stamp_counts(&private, "f1"));
    assert!(session_stamp_counts(&private, "u1"));
    assert!(session_stamp_counts(&session(Visibility::Org), "f1"));
}

#[test]
fn worker_when_side_session_or_run_bound() {
    let mut side = session(Visibility::Org);
    assert!(!is_worker_session(&side, false));
    assert!(is_worker_session(&side, true));
    side.origin_session_id = Some("o1".into());
    assert!(is_worker_session(&side, false));
}

#[test]
fn threads_to_move_excludes_target_and_foreign_resources_and_dedups() {
    let s = session(Visibility::Org);
    let own = thread("s1", "u1");
    let stamped = vec![
        thread("t1", "f1"),
        thread("t1", "f1"),
        thread("t2", "other-user"),
        thread("t3", "u1"),
        thread("t4", "f1-target"),
    ];
    let moved = session_threads_to_move(&s, "f1-target", Some(&own), &stamped);
    assert_eq!(moved, vec!["s1", "t1", "t3"]);
}

#[test]
fn threads_to_move_is_empty_when_everything_is_already_on_target() {
    let s = session(Visibility::Org);
    let stamped = vec![thread("t1", "f1")];
    assert!(session_threads_to_move(&s, "f1", None, &stamped).is_empty());
}

#[test]
fn list_keeps_own_and_stamped_only_under_memory_resource() {
    let s = session(Visibility::Org);
    // own thread under the factory resource (run-bound not needed for org sessions)
    let own = thread("s1", "f1");
    let stamped = vec![thread("t1", "f1"), thread("t2", "u1")];
    let legacy = vec![thread("s1", "legacy-sid-resource")];
    let listed = list_factory_session_threads(&s, Some(&own), false, &stamped, &legacy);
    let ids: Vec<&str> = listed.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["s1", "t1"]);
    // legacy overwrites the value of an equal id but keeps the first position
    assert_eq!(
        listed[0].resource_id.as_deref(),
        Some("legacy-sid-resource")
    );
}

#[test]
fn list_drops_stamped_threads_for_private_session_on_factory() {
    let s = session(Visibility::Private);
    let own = thread("s1", "f1");
    let stamped = vec![thread("t1", "f1")];
    let listed = list_factory_session_threads(&s, Some(&own), true, &stamped, &[]);
    assert_eq!(
        listed.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["s1"]
    );
}
