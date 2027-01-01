use super::rig::{BASE, FIRST, REPAIRED, Rig, SOURCE, SPEC, Test, find, operator, review, trail};
use super::verifier::{Mode, Verifier};
use serde_json::json;

const DIRECT: [&str; 15] = [
    "preflight@0", "spec_gate@0", "spec_review@0", "freeze@0", "implement@0", "identify@0", "checks@0",
    "verify@0", "gates@0", "candidate@0", "review_a@0", "review_b@0", "reviews@0", "certify@0", "report@0",
];

#[tokio::test]
async fn success_certifies_the_committed_tree_with_two_bound_reviews() -> Test {
    let db = crate::fixture().await?;
    let mut rig = Rig::start(&db.pool, SOURCE, Verifier::new(Mode::Clean)?).await?;
    let status = rig.drive(operator(vec![[review("alice", true), review("bob", true)]])).await?;
    assert_eq!(status, "success");
    let outcomes = rig.outcomes().await?;
    assert_eq!(trail(&outcomes), DIRECT);
    assert!(outcomes.iter().all(|o| o["status"] == "success"));
    let verify = find(&outcomes, "verify", 0).ok_or("verify")?;
    let certify = find(&outcomes, "certify", 0).ok_or("certify")?;
    assert_eq!(verify["output"]["commit"], FIRST.commit);
    assert_eq!(verify["output"]["base"], BASE);
    assert_eq!(verify["output"]["receipt"]["source_digest"], FIRST.digest);
    assert_eq!(certify["output"]["receipt"], verify["output"]["receipt"]);
    assert_eq!(certify["output"]["commit"], FIRST.commit);
    let report = &find(&outcomes, "report", 0).ok_or("report")?["output"];
    assert_eq!(report["spec"], SPEC);
    assert_eq!(report["commit"], FIRST.commit);
    assert_eq!(report["tree"], FIRST.tree);
    assert_eq!(report["reviews"]["tree"], FIRST.digest);
    assert_eq!(report["reviews"]["a"], json!({"reviewer": "alice", "tree": FIRST.digest, "approved": true}));
    assert_eq!(report["reviews"]["b"], json!({"reviewer": "bob", "tree": FIRST.digest, "approved": true}));
    let heads: Vec<_> = rig.snapshots.iter().map(|s| (s.node.as_str(), s.head.as_str(), s.tree.as_str(), s.dirty)).collect();
    assert_eq!(
        heads,
        [
            ("spec_review", BASE, "a2abbf616b0189873c5511455eb7c9dda59bc454", false),
            ("review_a", FIRST.commit, FIRST.tree, false),
            ("review_b", FIRST.commit, FIRST.tree, false),
        ]
    );
    assert!(rig.snapshots.iter().all(|s| s.remotes.is_empty()));
    assert_eq!(rig.snapshots[1].refs, [format!("refs/heads/main {}", FIRST.commit)]);
    assert_eq!(rig.steps_in("publish").await?, 0);
    assert_eq!(rig.steps_in("judge").await?, 2);
    rig.assert_replays().await
}

#[tokio::test]
async fn one_repair_replaces_the_candidate_and_earlier_reviews_do_not_carry_over() -> Test {
    let db = crate::fixture().await?;
    let mut rig = Rig::start(&db.pool, SOURCE, Verifier::new(Mode::Clean)?).await?;
    let rounds = vec![[review("alice", true), review("bob", false)], [review("alice", true), review("bob", true)]];
    assert_eq!(rig.drive(operator(rounds)).await?, "success");
    let outcomes = rig.outcomes().await?;
    let again = ["identify@1", "checks@1", "verify@1", "gates@1", "candidate@1", "review_a@1", "review_b@1", "reviews@1"];
    let mut expected: Vec<&str> = DIRECT[..13].to_vec();
    expected.push("repair@0");
    expected.extend(again);
    expected.extend(["certify@1", "report@1"]);
    assert_eq!(trail(&outcomes), expected);
    assert_eq!(find(&outcomes, "repair", 0).ok_or("repair")?["output"]["stdout"], format!("{} {} {}\n", REPAIRED.commit, REPAIRED.tree, REPAIRED.digest));
    let asked: Vec<_> = rig.asked.iter().map(|(node, config)| (node.as_str(), config["prompt"].as_str().unwrap_or_default())).collect();
    assert_eq!(
        asked,
        [
            ("spec_review", SPEC),
            ("review_a", FIRST.digest),
            ("review_b", FIRST.digest),
            ("review_a", REPAIRED.digest),
            ("review_b", REPAIRED.digest),
        ]
    );
    let second = find(&outcomes, "reviews", 1).ok_or("reviews@1")?;
    assert_eq!(second["output"]["tree"], REPAIRED.digest);
    assert_eq!(second["output"]["b"]["approved"], true);
    let trees: Vec<_> = rig.snapshots.iter().skip(1).map(|s| (s.head.as_str(), s.tree.as_str())).collect();
    assert_eq!(
        trees,
        [(FIRST.commit, FIRST.tree), (FIRST.commit, FIRST.tree), (REPAIRED.commit, REPAIRED.tree), (REPAIRED.commit, REPAIRED.tree)]
    );
    let verified = find(&outcomes, "verify", 1).ok_or("verify@1")?;
    assert_eq!(verified["output"]["commit"], REPAIRED.commit);
    assert_eq!(verified["output"]["receipt"]["source_digest"], REPAIRED.digest);
    let certified = find(&outcomes, "certify", 1).ok_or("certify@1")?;
    assert_eq!(certified["output"]["receipt"], verified["output"]["receipt"]);
    let report = &find(&outcomes, "report", 1).ok_or("report")?["output"];
    assert_eq!((report["commit"].as_str(), report["tree"].as_str()), (Some(REPAIRED.commit), Some(REPAIRED.tree)));
    assert_eq!(rig.steps_in("judge").await?, 3);
    assert_eq!(rig.steps_in("publish").await?, 0);
    rig.assert_replays().await
}
