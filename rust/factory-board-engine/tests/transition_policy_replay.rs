//! Replays `boards/transition-policy.js` (zod schema) captured from the original (node 20).
//! Each row is a policy result; `absent` marks an undefined result rather than JSON `null`.

use std::error::Error;

use factory_board_engine::transition_policy::parse_policy_result;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/transition_policy.json");

#[test]
fn transition_policy_matches_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let rows = fixture
        .get("transitionPolicy")
        .and_then(Value::as_array)
        .ok_or("transitionPolicy must be an array")?;
    for row in rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing name")?;
        let absent = row
            .get("absent")
            .and_then(Value::as_bool)
            .ok_or("missing absent")?;
        let input = row.get("input").ok_or("missing input")?;
        let ok = row.get("ok").and_then(Value::as_bool).ok_or("missing ok")?;
        let expected = row.get("output").ok_or("missing output")?;
        let result = parse_policy_result(if absent { None } else { Some(input) });
        match (ok, result) {
            (true, Ok(parsed)) => {
                let actual = match parsed {
                    Some(result) => serde_json::to_value(result)?,
                    None => Value::Null,
                };
                assert_eq!(&actual, expected, "{name}");
            }
            (false, Err(_)) => {}
            (ok, result) => {
                return Err(format!("{name}: expected ok={ok}, got {result:?}").into());
            }
        }
    }
    Ok(())
}
