//! Replays `cardRuleFacts` (`boards/card-facts.ts`), captured by calling the original JavaScript
//! (node 24) on the same cards. Each row's `expect` is the original's exact facts map; a row the
//! original throws on must be an error here too.

use std::error::Error;

use factory_board_engine::card_facts::card_rule_facts;
use serde::Deserialize;
use serde_json::{Map, Value};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/card_facts.json");

#[derive(Deserialize)]
struct Row {
    name: String,
    item: Value,
    #[serde(default)]
    expect: Option<Map<String, Value>>,
    #[serde(default)]
    throws: bool,
}

#[test]
fn card_rule_facts_match_the_original() -> TestResult {
    let rows: Vec<Row> = serde_json::from_str(FIXTURE)?;
    for row in rows {
        match (card_rule_facts(&row.item), row.expect, row.throws) {
            (Ok(facts), Some(expect), false) if facts == expect => {}
            (Err(_), None, true) => {}
            (result, _, _) => {
                return Err(format!("{}: got {result:?}", row.name).into());
            }
        }
    }
    Ok(())
}
