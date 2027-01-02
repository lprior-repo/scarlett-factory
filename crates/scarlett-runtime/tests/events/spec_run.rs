#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use proptest::prelude::*;
use scarlett_core::failure::FailureClass;
use scarlett_runtime::events::run::{end_key, start_key};
use scarlett_runtime::events::*;

fn end(
    outcome: RunOutcome,
    failure: Option<FailureClass>,
    usage: Option<Usage>,
) -> RunEnd<'static> {
    RunEnd {
        outcome,
        failure,
        model: None,
        usage,
        allowance_spent: false,
    }
}

#[test]
fn spec_301_failure_class_only_on_error() {
    assert!(
        end(RunOutcome::Error, Some(FailureClass::EnvFailure), None)
            .check()
            .is_ok()
    );
    assert!(matches!(
        end(RunOutcome::Complete, Some(FailureClass::EnvFailure), None).check(),
        Err(EventError::FailureWithoutError)
    ));
    assert!(matches!(
        end(RunOutcome::Interrupted, Some(FailureClass::FlakyTest), None).check(),
        Err(EventError::FailureWithoutError)
    ));
    assert!(end(RunOutcome::Interrupted, None, None).check().is_ok());
}

#[test]
fn spec_302_usage_must_not_be_negative() {
    let bad = [
        Usage {
            tokens: Some(-1),
            cost_usd: Some(0.0),
        },
        Usage {
            tokens: Some(0),
            cost_usd: Some(-0.01),
        },
        Usage {
            tokens: Some(0),
            cost_usd: Some(f64::NAN),
        },
    ];
    for usage in bad {
        assert!(matches!(
            end(RunOutcome::Complete, None, Some(usage)).check(),
            Err(EventError::NegativeUsage)
        ));
    }
    assert!(
        end(
            RunOutcome::Complete,
            None,
            Some(Usage {
                tokens: Some(10),
                cost_usd: Some(0.5)
            })
        )
        .check()
        .is_ok()
    );
}

#[test]
fn spec_303_reasons_from_the_open_runs_table_map_to_outcomes() {
    for outcome in [
        RunOutcome::Complete,
        RunOutcome::Error,
        RunOutcome::Interrupted,
    ] {
        assert_eq!(RunOutcome::from_reason(outcome.code()), Some(outcome));
    }
    assert_eq!(RunOutcome::from_reason("lost"), None);
    assert_eq!(RunOutcome::from_reason(""), None);
}

proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: proptest::test_runner::Config::default().cases.max(1_000),
        ..proptest::test_runner::Config::default()
    })]
    #[test]
    fn spec_304_start_and_end_keys_never_collide(a in "[a-z0-9:-]{1,40}", b in "[a-z0-9:-]{1,40}") {
        prop_assert_ne!(start_key(&a), end_key(&b));
        if a != b {
            prop_assert_ne!(start_key(&a), start_key(&b));
            prop_assert_ne!(end_key(&a), end_key(&b));
        }
    }
}

#[test]
fn spec_305_failure_classes_match_the_outcome_types_crate() {
    use strum::VariantArray;
    let ours: Vec<&str> = FailureClass::ALL.iter().map(|class| class.code()).collect();
    let theirs: Vec<&str> = scarlett_types::FailureClass::VARIANTS
        .iter()
        .map(|class| <&'static str>::from(*class))
        .collect();
    assert_eq!(ours, theirs);
    for class in FailureClass::ALL {
        assert_eq!(FailureClass::from_code(class.code()), Some(class));
    }
    assert_eq!(FailureClass::from_code("bad_luck"), None);
}
