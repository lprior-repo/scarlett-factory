//! Replays the intake-route and pull-request helpers of `@mastra/factory`'s factory-contract,
//! captured by calling the original JavaScript (node 20) on the same inputs. Each row's `expect`
//! is the original's exact output; every helper must return the same value for every row.

use std::error::Error;

use factory_board_engine::board_events::ArrivalKind;
use factory_board_engine::board_events::PullRequestSource;
use factory_board_engine::intake_routes::{
    IntakeRoute, ends_in_catch_all, kinds_taken_whole, places_arrivals,
};
use factory_board_engine::pull_requests::{
    PullRequestItem, is_open_pull_request_source, pointed_pull_request,
    pull_request_source_indices, pull_request_source_number, working_pull_request,
};
use serde::Deserialize;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/contract_helpers.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    places_arrivals: Vec<RouteRow<bool>>,
    kinds_taken_whole: Vec<RouteRow<Vec<ArrivalKind>>>,
    ends_in_catch_all: Vec<CatchAllRow>,
    pull_request_source_number: Vec<SourceRow<Option<f64>>>,
    is_open_pull_request_source: Vec<SourceRow<bool>>,
    pull_request_sources: Vec<ItemRow<Vec<usize>>>,
    working_pull_request: Vec<WorkingRow>,
    pointed_pull_request: Vec<ItemRow<Option<f64>>>,
}

#[derive(Deserialize)]
struct RouteRow<T> {
    name: String,
    route: IntakeRoute,
    expect: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatchAllRow {
    name: String,
    routes: Vec<IntakeRoute>,
    board_key: String,
    expect: bool,
}

#[derive(Deserialize)]
struct SourceRow<T> {
    name: String,
    source: PullRequestSource,
    expect: T,
}

#[derive(Deserialize)]
struct ItemRow<T> {
    name: String,
    item: PullRequestItem,
    expect: T,
}

#[derive(Deserialize)]
struct WorkingRow {
    name: String,
    item: PullRequestItem,
    expect: Option<usize>,
    #[serde(default)]
    except: Option<f64>,
}

fn fixture() -> Result<Fixture, Box<dyn Error>> {
    Ok(serde_json::from_str(FIXTURE)?)
}

fn check<T: PartialEq + std::fmt::Debug>(name: &str, actual: &T, expect: &T) -> TestResult {
    if actual == expect {
        Ok(())
    } else {
        Err(format!("{name}: got {actual:?}, expected {expect:?}").into())
    }
}

#[test]
fn places_arrivals_matches_original() -> TestResult {
    for row in fixture()?.places_arrivals {
        check(&row.name, &places_arrivals(&row.route), &row.expect)?;
    }
    Ok(())
}

#[test]
fn kinds_taken_whole_matches_original() -> TestResult {
    for row in fixture()?.kinds_taken_whole {
        check(&row.name, &kinds_taken_whole(&row.route), &row.expect)?;
    }
    Ok(())
}

#[test]
fn ends_in_catch_all_matches_original() -> TestResult {
    for row in fixture()?.ends_in_catch_all {
        let actual = ends_in_catch_all(&row.routes, &row.board_key);
        check(&row.name, &actual, &row.expect)?;
    }
    Ok(())
}

#[test]
fn pull_request_source_number_matches_original() -> TestResult {
    for row in fixture()?.pull_request_source_number {
        check(
            &row.name,
            &pull_request_source_number(&row.source),
            &row.expect,
        )?;
    }
    Ok(())
}

#[test]
fn is_open_pull_request_source_matches_original() -> TestResult {
    for row in fixture()?.is_open_pull_request_source {
        check(
            &row.name,
            &is_open_pull_request_source(&row.source),
            &row.expect,
        )?;
    }
    Ok(())
}

#[test]
fn pull_request_sources_matches_original() -> TestResult {
    for row in fixture()?.pull_request_sources {
        check(
            &row.name,
            &pull_request_source_indices(&row.item),
            &row.expect,
        )?;
    }
    Ok(())
}

#[test]
fn working_pull_request_matches_original() -> TestResult {
    for row in fixture()?.working_pull_request {
        let actual = working_pull_request(&row.item, row.except);
        check(&row.name, &actual, &row.expect)?;
    }
    Ok(())
}

#[test]
fn pointed_pull_request_matches_original() -> TestResult {
    for row in fixture()?.pointed_pull_request {
        check(&row.name, &pointed_pull_request(&row.item), &row.expect)?;
    }
    Ok(())
}
