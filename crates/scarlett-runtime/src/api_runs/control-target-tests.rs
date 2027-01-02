use super::*;

fn source(status: Status) -> Run {
    let mut run = Run::new("01JNQVR7M0EJ5GKAT2SC4ERS1Z".parse().unwrap(), status);
    run.checkpoint_push = true;
    run
}

fn destination() -> RunId {
    "01JNQVR7M0EJ5GKAT2SC4ERS20".parse().unwrap()
}

#[test]
fn checkpoint_targets_distinguish_ordinal_latest_and_numbered_visit() {
    assert_eq!("@3".parse::<ForkTarget>().unwrap(), ForkTarget::Ordinal(3));
    assert_eq!("review".parse::<ForkTarget>().unwrap(), ForkTarget::LatestVisit("review".to_owned()));
    assert_eq!("review@2".parse::<ForkTarget>().unwrap(), ForkTarget::SpecificVisit("review".to_owned(), 2));
    assert!("@0".parse::<ForkTarget>().is_err());
    assert!("review@0".parse::<ForkTarget>().is_err());
}

#[test]
fn active_runs_reject_both_retry_and_rewind() {
    let run = source(Status::Running);
    for command in [
        Command::Retry { new_id: destination() },
        Command::Rewind { new_id: destination(), target: None },
    ] {
        let error = transition(&run, &Actor::User("reviewer".to_owned()), &command, None).unwrap_err();
        let ControlError::Conflict { detail, .. } = error else { panic!("unexpected rejection") };
        assert!(detail.contains("must be terminal"));
    }
}

#[test]
fn fork_rejects_empty_commit_and_keeps_only_selected_entries() {
    let mut run = source(Status::Succeeded);
    run.timeline.entries = [1, 3, 4].into_iter().map(|ordinal| TimelineEntry {
        ordinal,
        checkpoint_seq: ordinal,
        execution: 1,
        firing: ordinal,
        attempt: 1,
        node_name: "build".to_owned(),
        visit: ordinal as u32,
        stage: None,
        workspace: None,
        run_commit_sha: Some(format!("sha-{ordinal}")),
        diff_summary: None,
    }).collect();
    let command = Command::Fork { new_id: destination(), target: Some(ForkTarget::Ordinal(3)) };
    let actor = Actor::User("reviewer".to_owned());
    let result = transition(&run, &actor, &command, None).unwrap();
    assert_eq!(result.inserted.unwrap().timeline.entries.iter().map(|entry| entry.ordinal).collect::<Vec<_>>(), vec![1, 3]);
    run.timeline.entries[1].run_commit_sha = Some("  ".to_owned());
    let error = transition(&run, &actor, &command, None).unwrap_err();
    assert!(matches!(error, ControlError::Invalid { detail } if detail.contains("no git_commit_sha")));
}

#[test]
fn fork_target_requires_selected_commit() {
    let mut run = source(Status::Succeeded);
    run.timeline.entries = (1..=2).map(|ordinal| TimelineEntry {
        ordinal, checkpoint_seq: ordinal, execution: 1, firing: ordinal,
        attempt: 1, node_name: "build".to_owned(), visit: ordinal as u32,
        stage: None, workspace: None, run_commit_sha: Some("abc".to_owned()),
        diff_summary: None,
    }).collect();
    let actor = Actor::User("reviewer".to_owned());
    let command = Command::Fork { new_id: destination(), target: Some(ForkTarget::Ordinal(2)) };
    let result = transition(&run, &actor, &command, None).unwrap();
    let ResultKind::Lineage(lineage) = result.result else { panic!("expected lineage") };
    assert_eq!(lineage.target, "@2");
    assert_eq!(lineage.checkpoint_sha, "abc");
    run.timeline.entries[1].run_commit_sha = None;
    let error = transition(&run, &actor, &command, None).unwrap_err();
    assert!(matches!(error, ControlError::Invalid { detail } if detail.contains("no git_commit_sha")));
}

#[test]
fn empty_timeline_cannot_supply_an_implicit_checkpoint() {
    let run = source(Status::Succeeded);
    let error = transition(
        &run,
        &Actor::User("reviewer".to_owned()),
        &Command::Fork { new_id: destination(), target: None },
        None,
    ).unwrap_err();
    assert_eq!(error, ControlError::Invalid { detail: "the run has no checkpoint to fork at".to_owned() });
}
