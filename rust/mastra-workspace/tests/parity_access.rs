//! Parity with `environment/repository-access.js`: group splitting and the grouped
//! access planner, replayed against the provider-call trace the original recorded.

mod common;

use std::cell::RefCell;
use std::collections::HashMap;
use std::convert::Infallible;
use std::rc::Rc;

use common::{TestResult, array, fixture, str_of};
use mastra_workspace::repository_access::{
    GroupedRepositoryAccess, VersionControl, group_repository_ids,
};
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Group(Vec<String>),
    Own(String),
}

/// Provider double matching the oracle: a group containing `r0` is refused; any other
/// group is granted one token per repository; own mints are `own-<id>`.
struct Provider {
    calls: Rc<RefCell<Vec<Call>>>,
}

impl VersionControl for Provider {
    type Access = String;
    type Error = Infallible;

    fn repositories_access(
        &mut self,
        _org_id: &str,
        repository_ids: &[String],
    ) -> Result<Option<HashMap<String, String>>, Infallible> {
        self.calls
            .borrow_mut()
            .push(Call::Group(repository_ids.to_vec()));
        if repository_ids.iter().any(|id| id == "r0") {
            return Ok(None);
        }
        Ok(Some(
            repository_ids
                .iter()
                .map(|id| (id.clone(), format!("t-{id}")))
                .collect(),
        ))
    }

    fn repository_access(
        &mut self,
        _org_id: &str,
        repository_id: &str,
    ) -> Result<String, Infallible> {
        self.calls
            .borrow_mut()
            .push(Call::Own(repository_id.to_owned()));
        Ok(format!("own-{repository_id}"))
    }
}

fn strings(value: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    array(value)?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "expected a string".into())
        })
        .collect()
}

#[test]
fn group_ids_match_original_splitting() -> TestResult {
    for case in array(&fixture("group_ids.json")?)? {
        let input = strings(&case["input"])?;
        let expected: Vec<Vec<String>> = array(&case["expected"])?
            .iter()
            .map(strings)
            .collect::<Result<_, _>>()?;
        assert_eq!(group_repository_ids(&input), expected, "input {input:?}");
    }
    Ok(())
}

#[test]
fn grouped_access_replays_original_provider_calls() -> TestResult {
    let ids: Vec<String> = (0..11).map(|i| format!("r{i}")).collect();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut planner = GroupedRepositoryAccess::new(
        Provider {
            calls: Rc::clone(&calls),
        },
        "org",
        &ids,
    );

    for step in array(&fixture("group_access.json")?)? {
        let requested = str_of(step, "requested")?;
        let at = step["at"].as_i64().ok_or("missing at")?;
        calls.borrow_mut().clear();

        let Ok(token) = planner.access(requested, at);
        let expected: Vec<Call> = array(&step["calls"])?
            .iter()
            .map(|call| match call["kind"].as_str() {
                Some("group") => Ok(Call::Group(strings(&call["ids"])?)),
                _ => Ok(Call::Own(str_of(call, "id")?.to_owned())),
            })
            .collect::<Result<_, Box<dyn std::error::Error>>>()?;
        assert_eq!(*calls.borrow(), expected, "requested {requested} at {at}");

        // The token is the one the last provider call returned.
        match expected.last() {
            Some(Call::Own(id)) => {
                assert_eq!(token, format!("own-{id}"), "token for {requested} at {at}")
            }
            other => {
                return Err(format!(
                    "step {requested} at {at} must end in an own mint, got {other:?}"
                )
                .into());
            }
        }
    }
    Ok(())
}
