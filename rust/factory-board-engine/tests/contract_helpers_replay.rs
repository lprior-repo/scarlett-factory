#![allow(clippy::unwrap_used)]
#![allow(clippy::panic)]
#![allow(clippy::unnecessary_unwrap)]
#![allow(clippy::vec_init_then_push)]
//! Replays contract helper functions captured from the original (Node 20) against the Rust port.
//! Each case is an input and its expected output; the Rust implementation must match.

use std::error::Error;

use factory_board_engine::board_events::{ArrivalKind, PullRequestSource};
use factory_board_engine::intake_routes::{
    IntakeRoute, ends_in_catch_all, kinds_taken_whole, places_arrivals,
};
use factory_board_engine::pull_requests::{
    PullRequestItem, is_open_pull_request_source, pointed_pull_request,
    pull_request_source_indices, pull_request_source_number, working_pull_request,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/contract_helpers.json");

fn fixture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(FIXTURE)?)
}

fn check<T: PartialEq + std::fmt::Debug>(name: &str, actual: &T, expect: &T) -> TestResult {
    if actual == expect {
        Ok(())
    } else {
        Err(format!("{name}: got {actual:?}, expected {expect:?}").into())
    }
}

fn f64_to_u32(value: Option<f64>) -> Option<u32> {
    value
        .and_then(|n| u32::try_from(n as u64).ok())
        .filter(|n| *n > 0)
}

fn arrival_kind_from_str(kind: &str) -> ArrivalKind {
    match kind {
        "issue" => ArrivalKind::Issue,
        "pull_request" => ArrivalKind::PullRequest,
        _ => panic!("unknown arrival kind: {}", kind),
    }
}

#[test]
fn places_arrivals_matches_original() -> TestResult {
    for row in fixture()?
        .get("placesArrivals")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let route: IntakeRoute = serde_json::from_value(row.get("route").unwrap().clone())?;
        let expect = row.get("expect").unwrap().as_bool().unwrap();
        let actual = places_arrivals(&route);
        check(name, &actual, &expect)?;
    }
    Ok(())
}

#[test]
fn kinds_taken_whole_matches_original() -> TestResult {
    for row in fixture()?
        .get("kindsTakenWhole")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let route: IntakeRoute = serde_json::from_value(row.get("route").unwrap().clone())?;
        let expect_value = row.get("expect").unwrap();
        let expect: Vec<ArrivalKind> = expect_value
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|v| arrival_kind_from_str(v.as_str().unwrap()))
                    .collect()
            })
            .unwrap_or_default();
        let actual = kinds_taken_whole(&route);
        check(name, &actual, &expect)?;
    }
    Ok(())
}

#[test]
fn ends_in_catch_all_matches_original() -> TestResult {
    for row in fixture()?
        .get("endsInCatchAll")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let routes_value = row.get("routes").unwrap();
        let board_key = row.get("boardKey").unwrap().as_str().unwrap();
        let routes: Vec<IntakeRoute> = routes_value
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|r| serde_json::from_value(r.clone()).unwrap())
                    .collect()
            })
            .unwrap_or_default();
        let expect = row.get("expect").unwrap().as_bool().unwrap();
        let actual = ends_in_catch_all(&routes, board_key);
        check(name, &actual, &expect)?;
    }
    Ok(())
}

#[test]
fn is_open_pull_request_source_matches_original() -> TestResult {
    for row in fixture()?
        .get("isOpenPullRequestSource")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let source: PullRequestSource = serde_json::from_value(row.get("source").unwrap().clone())?;
        let expect = row.get("expect").unwrap().as_bool().unwrap();
        let actual = is_open_pull_request_source(&source);
        check(name, &actual, &expect)?;
    }
    Ok(())
}

#[test]
fn pull_request_source_number_matches_original() -> TestResult {
    for row in fixture()?
        .get("pullRequestSourceNumber")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let source: PullRequestSource = serde_json::from_value(row.get("source").unwrap().clone())?;
        let expect = row.get("expect").unwrap();
        let actual = pull_request_source_number(&source);
        let expect_u32 = f64_to_u32(expect.as_f64());
        check(name, &actual, &expect_u32)?;
    }
    Ok(())
}

#[test]
fn pull_request_sources_matches_original() -> TestResult {
    for row in fixture()?
        .get("pullRequestSources")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let item: PullRequestItem = serde_json::from_value(row.get("item").unwrap().clone())?;
        let expect_value = row.get("expect").unwrap();
        let expect: Vec<usize> = expect_value
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_u64().and_then(|n| n.try_into().ok()))
                    .collect()
            })
            .unwrap_or_default();
        let actual = pull_request_source_indices(&item);
        check(name, &actual, &expect)?;
    }
    Ok(())
}

#[test]
fn working_pull_request_matches_original() -> TestResult {
    for row in fixture()?
        .get("workingPullRequest")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let item: PullRequestItem = serde_json::from_value(row.get("item").unwrap().clone())?;
        let except_value = row.get("except");
        let except = if except_value.is_none() || except_value.unwrap().is_null() {
            None
        } else {
            except_value.unwrap().as_f64()
        };
        let expect_value = row.get("expect").unwrap();
        let expect: Option<usize> = if expect_value.is_null() {
            None
        } else {
            expect_value.as_u64().and_then(|n| n.try_into().ok())
        };
        let actual = working_pull_request(&item, except);
        check(name, &actual, &expect)?;
    }
    Ok(())
}

#[test]
fn pointed_pull_request_matches_original() -> TestResult {
    for row in fixture()?
        .get("pointedPullRequest")
        .unwrap()
        .as_array()
        .unwrap()
    {
        let name = row.get("name").unwrap().as_str().unwrap();
        let item: PullRequestItem = serde_json::from_value(row.get("item").unwrap().clone())?;
        let expect = row.get("expect").unwrap();
        let actual = pointed_pull_request(&item);
        let expect_f64 = expect.as_f64();
        check(name, &actual, &expect_f64)?;
    }
    Ok(())
}
