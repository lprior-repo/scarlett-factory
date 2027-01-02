use super::*;
use serde_json::json;

fn command() -> SteerCommand {
    SteerCommand {
        command_id: Uuid::from_u128(9),
        key: StepKey {
            run_id: Uuid::from_u128(1),
            execution: 2,
            firing: 3,
            attempt: 4,
        },
        claim_no: 5,
        node: "draft".into(),
        dedupe_key: "steer-1".into(),
        text: "make it shorter".into(),
    }
}

fn signal(outcome: Option<&str>, command: &SteerCommand) -> SignalRow {
    SignalRow {
        command_id: command.command_id,
        kind: SignalKind::Steer,
        run_id: command.key.run_id,
        execution: command.key.execution,
        firing: command.key.firing,
        attempt: command.key.attempt,
        claim_no: command.claim_no,
        node: Some(command.node.clone()),
        dedupe_key: command.dedupe_key.clone(),
        text: Some(command.text.clone()),
        outcome: outcome.map(str::to_owned),
        acked: false,
    }
}

#[test]
fn embedded_router_supports_turns_but_not_live_operations() {
    let provider = Provider::EMBEDDED_ROUTER;
    assert_eq!(provider.require([]), Ok(()));
    for capability in [
        Capability::LiveEdit,
        Capability::BackgroundTurns,
    ] {
        assert_eq!(
            provider.require([capability]),
            Err(Unsupported {
                provider: "embedded-router",
                capability,
            })
        );
    }
}

#[test]
fn unsupported_provider_error_names_the_missing_capability() {
    let error = Provider::EMBEDDED_ROUTER
        .require([Capability::LiveEdit])
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "provider embedded-router does not support live_edit"
    );
    let _: &dyn std::error::Error = &error;
}

#[test]
fn config_requests_only_real_capabilities() {
    assert_eq!(requested_capabilities(&json!({})), Ok(Vec::new()));
    assert_eq!(session_enabled(&json!({})), Ok(false));
    assert_eq!(session_enabled(&json!({"session": true})), Ok(true));
    assert_eq!(
        requested_capabilities(&json!({"stream": true, "live_edit": true})),
        Ok(vec![Capability::Streaming, Capability::LiveEdit])
    );
    assert!(requested_capabilities(&json!({"stream": "yes"})).is_err());
    assert!(session_enabled(&json!({"session": 1})).is_err());
    let requested = requested_capabilities(&json!({"stream": true})).unwrap();
    assert_eq!(Provider::EMBEDDED_ROUTER.require(requested), Ok(()));
}

#[test]
fn steer_commands_are_bounded_and_addressed() {
    assert!(command().validate().is_ok());
    for mutate in [
        (|c: &mut SteerCommand| c.claim_no = 0) as fn(&mut SteerCommand),
        |c| c.key.attempt = -1,
        |c| c.node = "n".repeat(MAX_NODE_BYTES + 1),
        |c| c.dedupe_key.clear(),
        |c| c.text = "x".repeat(MAX_PAYLOAD_BYTES + 1),
    ] {
        let mut bad = command();
        mutate(&mut bad);
        assert!(bad.validate().is_err());
    }
}

#[test]
fn recorded_delivery_is_idempotent_and_never_replays_an_effect() {
    let command = command();
    let applied = signal(Some("applied"), &command);
    assert!(matches!(
        applied.recorded_delivery(),
        Ok(Some(Delivery::Applied))
    ));
    assert!(!applied.same_command(&SteerCommand {
        text: "different".into(),
        ..command.clone()
    }));
    assert!(signal(Some("stale"), &command)
        .same_command(&command));
    assert!(matches!(
        signal(Some("applied"), &command).recorded_delivery(),
        Ok(Some(Delivery::Applied))
    ));
    for value in ["applied", "duplicate", "stale", "unsupported"] {
        assert!(Delivery::parse(value).is_ok());
    }
    assert!(Delivery::parse("unknown").is_err());
}

#[test]
fn interrupt_rows_are_not_steer() {
    let command = command();
    let mut row = signal(None, &command);
    row.kind = SignalKind::Other;
    row.acked = true;
    assert_eq!(row.kind, SignalKind::Other);
    assert!(row.acked);
    assert!(matches!(
        SignalKind::parse("interrupt"),
        Ok(SignalKind::Other)
    ));
    assert!(matches!(SignalKind::parse("cancel"), Ok(SignalKind::Other)));
}

#[test]
fn a_second_turn_replays_history_then_its_own_frozen_input() {
    let history = History {
        turns: vec![Turn {
            seq: 1,
            input: "first question\n\nmake it shorter".into(),
            output: "first answer".into(),
        }],
    };
    let messages = replay_messages(Some("rules"), &history, "second question").unwrap();
    let pairs: Vec<(&str, &str)> = messages
        .iter()
        .map(|message| (message.role, message.content.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("system", "rules"),
            ("user", "first question\n\nmake it shorter"),
            ("assistant", "first answer"),
            ("user", "second question"),
        ]
    );
}

#[test]
fn steers_are_folded_into_one_bounded_turn_input() {
    let steers = vec![
        (Uuid::from_u128(10), "make it shorter".to_owned()),
        (Uuid::from_u128(11), "use bullets".to_owned()),
    ];
    assert_eq!(
        compose_input("question", &steers).unwrap(),
        "question\n\nmake it shorter\n\nuse bullets"
    );
    assert!(compose_input("  ", &steers).is_err());
    assert!(compose_input("question", &[(Uuid::nil(), "x".repeat(MAX_PAYLOAD_BYTES))]).is_err());
}

#[test]
fn interrupted_or_empty_turns_are_never_replayed_as_success() {
    assert!(replay_messages(None, &History::default(), "").is_err());
    let mut broken = History::default();
    broken.turns.push(Turn {
        seq: 1,
        input: "question".into(),
        output: String::new(),
    });
    assert!(replay_messages(None, &broken, "next").is_err());
}
