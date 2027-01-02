use super::*;

#[test]
fn policy_dedupe_identity_preserves_kind_firing_and_attempt() -> Result<(), sqlx::Error> {
    let admitted = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 2,
        decision: Admission::Admit,
    };
    let expected = decision_identity(&admitted);
    assert!(expected.is_some());
    assert!(queued_decision(&encode(&admitted)?)? == expected);
    let blocked = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 2,
        decision: Admission::Block("reason".into()),
    };
    assert!(decision_identity(&blocked) == expected);
    for event in [
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 2,
            choices: Vec::new(),
        },
        Event::Admitted {
            firing: None,
            attempt: 2,
            decision: Admission::Admit,
        },
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 2,
            decision: Admission::Admit,
        },
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 3,
            decision: Admission::Admit,
        },
        Event::Cancel(Target::Root),
    ] {
        assert!(decision_identity(&event) != expected);
    }
    Ok(())
}

#[test]
fn web_entry_futures_are_send() {
    fn require_send<T: Send>(_: T) {}
    let check: fn(&PgPool, PreparedCalculation) = |pool, prepared| {
        require_send(cancel_execution(pool, "project", Uuid::nil(), 0));
        require_send(start_yaml(pool, "project", "key", "nodes: {}", Value::Null));
        require_send(start_calculation(pool, "project", "key", prepared));
    };
    let _ = check;
}
