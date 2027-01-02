#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use proptest::prelude::*;
use scarlett_types::*;
use strum::VariantArray;

fn codes<T: VariantArray + ToString>() -> Vec<String> {
    T::VARIANTS.iter().map(ToString::to_string).collect()
}

#[test]
fn spec_001_bead_id_accepts_valid() {
    for ok in ["a", "vb-112", "ex-o1-kr1", &"a".repeat(64)] {
        assert_eq!(BeadId::parse(ok).unwrap().as_str(), ok);
    }
}

#[test]
fn spec_001_bead_id_rejects_invalid() {
    assert_eq!(BeadId::parse(""), Err(IdError::Empty));
    assert_eq!(
        BeadId::parse(&"a".repeat(65)),
        Err(IdError::TooLong { len: 65 })
    );
    assert_eq!(
        BeadId::parse("Vb-1"),
        Err(IdError::BadChar { ch: 'V', at: 0 })
    );
    assert_eq!(
        BeadId::parse("vb_1"),
        Err(IdError::BadChar { ch: '_', at: 2 })
    );
    assert_eq!(
        BeadId::parse("vb 1"),
        Err(IdError::BadChar { ch: ' ', at: 2 })
    );
    assert_eq!(BeadId::parse("-vb"), Err(IdError::EdgeHyphen));
    assert_eq!(BeadId::parse("vb-"), Err(IdError::EdgeHyphen));
}

#[test]
fn spec_001_bead_id_deserialize_validates() {
    assert!(serde_json::from_str::<BeadId>("\"vb-112\"").is_ok());
    assert!(serde_json::from_str::<BeadId>("\"VB 112\"").is_err());
}

proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: proptest::test_runner::Config::default().cases.max(1_000),
        ..proptest::test_runner::Config::default()
    })]
    #[test]
    fn spec_001_valid_ids_round_trip(s in "[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?") {
        let id = BeadId::parse(&s).unwrap();
        let json = serde_json::to_string(&id).unwrap();
        prop_assert_eq!(serde_json::from_str::<BeadId>(&json).unwrap(), id);
    }

    #[test]
    fn spec_001_parse_never_panics(s in ".*") {
        let _ = BeadId::parse(&s);
    }
}

#[test]
fn spec_002_wire_codes_match_design() {
    assert_eq!(
        codes::<Station>(),
        [
            "plan",
            "contract",
            "implement",
            "gate",
            "review",
            "merge",
            "outcome"
        ]
    );
    assert_eq!(
        codes::<FlowItem>(),
        ["feature", "defect", "risk", "debt", "improvement"]
    );
    assert_eq!(
        codes::<PlanType>(),
        ["planned", "unplanned", "canceled", "aged"]
    );
    assert_eq!(codes::<Tier>(), ["cheap", "mid", "smart"]);
    assert_eq!(
        codes::<Domain>(),
        ["incubation", "transformation", "core", "platform"]
    );
    assert_eq!(
        codes::<FailureClass>(),
        [
            "contract_ambiguous",
            "contract_wrong",
            "model_capability",
            "missing_context",
            "flaky_test",
            "env_failure",
            "merge_conflict",
            "wrong_route",
            "review_disagreement",
            "hypothesis_refuted",
        ]
    );
    assert_eq!(
        codes::<EvidenceLevel>(),
        [
            "tested",
            "property_tested",
            "fuzzed",
            "model_checked",
            "proven"
        ]
    );
    assert_eq!(codes::<Direction>(), ["up", "down"]);
}

#[test]
fn spec_002_serde_and_strum_agree() {
    for s in Station::VARIANTS {
        assert_eq!(serde_json::to_string(s).unwrap(), format!("\"{s}\""));
        assert_eq!(s.to_string().parse::<Station>().unwrap(), *s);
    }
    for f in FailureClass::VARIANTS {
        assert_eq!(serde_json::to_string(f).unwrap(), format!("\"{f}\""));
        assert_eq!(f.to_string().parse::<FailureClass>().unwrap(), *f);
    }
    assert!(EvidenceLevel::Tested < EvidenceLevel::Proven);
    assert!(Tier::Cheap < Tier::Smart);
    assert!(
        Station::Gate.is_machine() && Station::Merge.is_machine() && Station::Outcome.is_machine()
    );
    assert!(!Station::Review.is_machine());
}

#[test]
fn spec_003_fail_needs_a_cause_and_only_fail_has_one() {
    assert_eq!(
        EventKind::from_parts("fail", Some("flaky_test")),
        Ok(EventKind::Fail {
            cause: FailureClass::FlakyTest
        })
    );
    assert_eq!(
        EventKind::from_parts("fail", None),
        Err(CodeError::FailWithoutCause)
    );
    assert_eq!(
        EventKind::from_parts("done", Some("flaky_test")),
        Err(CodeError::CauseWithoutFail {
            kind: "done".into()
        })
    );
    assert_eq!(
        EventKind::from_parts("nope", None),
        Err(CodeError::UnknownKind("nope".into()))
    );
    assert_eq!(
        EventKind::from_parts("fail", Some("nope")),
        Err(CodeError::UnknownCause("nope".into()))
    );
    let k = EventKind::Fail {
        cause: FailureClass::EnvFailure,
    };
    assert_eq!(
        (k.code(), k.cause()),
        ("fail", Some(FailureClass::EnvFailure))
    );
    assert_eq!(
        (EventKind::Done.code(), EventKind::Done.cause()),
        ("done", None)
    );
}

#[test]
fn spec_009_idem_key_is_bead_station_kind_attempt() {
    let ev = NewEvent::builder()
        .bead_id(BeadId::parse("vb-112").unwrap())
        .at("2026-12-13T00:00:00Z".parse().unwrap())
        .station(Station::Implement)
        .kind(EventKind::Fail {
            cause: FailureClass::FlakyTest,
        })
        .attempt(2)
        .build();
    assert_eq!(ev.idem_key(), "vb-112:implement:fail:2");
}
