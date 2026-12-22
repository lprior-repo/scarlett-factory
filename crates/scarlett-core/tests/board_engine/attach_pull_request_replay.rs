use std::error::Error;

use scarlett_core::board_engine::attach_linked::{attach_admits, pull_request_review_phase};
use scarlett_core::board_engine::board::Board;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/attach_pull_request.jsonl");

#[test]
fn pull_request_attaches_to_open_card_on_review_board() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let fixture: Value = serde_json::from_str(line)?;
        let phases = fixture["board"]["phases"]
            .as_object()
            .ok_or("board phases")?
            .clone();
        let board = Board::new(phases);
        let card = &fixture["card"];
        let card_source = card["source"].as_str().ok_or("card source")?;
        let terminal = card["terminal"].as_bool().ok_or("terminal")?;

        assert_eq!(
            pull_request_review_phase(&board),
            fixture["pullRequestReview"].as_str()
        );
        assert_eq!(
            attach_admits(Some(&board), card_source, terminal),
            fixture["admitted"].as_bool().ok_or("admitted")?
        );
        graded += 1;
    }
    assert!(graded > 0, "fixture has no cases");
    Ok(())
}
