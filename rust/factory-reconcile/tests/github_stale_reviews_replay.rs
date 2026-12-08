//! Replays `fixtures/github_stale_reviews_capture.jsonl` (captured from the original JS under
//! Node 24.14.0 by the disposable capture script over the installed `@mastra/factory`) against
//! the `github_stale_reviews` port. Verdict rows run the predicates over each captured body;
//! select rows run `select_stale_factory_reviews` over the captured review list with a recording
//! author fake and check the selected review ids and the fake's call order — the ordered side
//! effect of the call.

use factory_reconcile::github_stale_reviews::{
    Approving, Review, ReviewState, is_factory_approve_verdict, is_factory_request_changes_verdict,
    select_stale_factory_reviews,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/github_stale_reviews_capture.jsonl");

/// The row counts the capture script produced: 15 approve bodies, 12 request-changes bodies,
/// and 16 selection scenarios.
const VERDICT_ROWS: usize = 27;
const SELECT_ROWS: usize = 16;

fn rows() -> Result<Vec<Value>, Box<dyn Error>> {
    FIXTURE
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

fn review(value: &Value) -> Result<Review, Box<dyn Error>> {
    Ok(Review {
        id: value["id"].as_str().ok_or("review id")?.to_owned(),
        author: value["author"].as_str().map(str::to_owned),
        body: value["body"].as_str().map(str::to_owned),
        state: ReviewState::from_state(value["state"].as_str().ok_or("review state")?),
        submitted_at: value["submittedAt"].as_str().map(str::to_owned),
    })
}

fn approving(value: &Value) -> Result<Approving, Box<dyn Error>> {
    Ok(Approving {
        review_id: value["reviewId"]
            .as_str()
            .ok_or("approval review id")?
            .to_owned(),
        author: value["author"]
            .as_str()
            .ok_or("approval author")?
            .to_owned(),
    })
}

fn string_list(value: &Value, field: &str) -> Result<Vec<String>, Box<dyn Error>> {
    value[field]
        .as_array()
        .ok_or("array")?
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .ok_or_else(|| Box::<dyn Error>::from("string entry"))
                .map(str::to_owned)
        })
        .collect()
}

#[test]
fn github_stale_reviews_matches_original() -> TestResult {
    let mut verdict_rows = 0;
    let mut select_rows = 0;
    for row in rows()? {
        match row["kind"].as_str().ok_or("row kind")? {
            "verdict" => {
                verdict_rows += 1;
                let body = row.get("body").and_then(Value::as_str);
                let expected = row["output"].as_bool().ok_or("verdict output")?;
                let actual = match row["fn"].as_str().ok_or("verdict fn")? {
                    "approve" => is_factory_approve_verdict(body),
                    "request_changes" => is_factory_request_changes_verdict(body),
                    other => return Err(format!("unknown verdict fn {other}").into()),
                };
                assert_eq!(actual, expected, "{} verdict for {body:?}", row["fn"]);
            }
            "select" => {
                select_rows += 1;
                let name = row["name"].as_str().ok_or("select name")?;
                let reviews: Result<Vec<Review>, Box<dyn Error>> = row["input"]["reviews"]
                    .as_array()
                    .ok_or("reviews array")?
                    .iter()
                    .map(review)
                    .collect();
                let reviews = reviews?;
                let approving = approving(&row["input"]["approving"])?;
                let trusted: HashSet<String> = string_list(&row["input"], "trustedAuthors")?
                    .into_iter()
                    .collect();
                let queries = RefCell::new(Vec::new());
                let selected = select_stale_factory_reviews(&reviews, &approving, &|login| {
                    queries.borrow_mut().push(login.to_owned());
                    trusted.contains(login)
                });
                let expected_ids = string_list(&row["output"], "ids")?;
                let actual_ids: Vec<&str> =
                    selected.iter().map(|review| review.id.as_str()).collect();
                assert_eq!(
                    json!(actual_ids),
                    json!(expected_ids),
                    "selected ids for {name}"
                );
                let expected_queries = string_list(&row["output"], "queries")?;
                assert_eq!(
                    json!(*queries.borrow()),
                    json!(expected_queries),
                    "author queries for {name}"
                );
            }
            other => return Err(format!("unknown row kind {other}").into()),
        }
    }
    assert_eq!(verdict_rows, VERDICT_ROWS, "verdict row count");
    assert_eq!(select_rows, SELECT_ROWS, "select row count");
    Ok(())
}
