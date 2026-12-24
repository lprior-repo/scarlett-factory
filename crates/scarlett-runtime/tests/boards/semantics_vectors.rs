fn object(entries: Vec<(&str, serde_json::Value)>) -> serde_json::Value {
    serde_json::Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

pub fn load() -> Vec<serde_json::Value> {
    vec![
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("building"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("planning"))]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("intake"))]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("pr-review"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            ("inputs", object(vec![("stage", serde_json::json!("done"))])),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("canceled"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("building"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("awaitsAcceptance")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("planning"))]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("github")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("gitlab")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("linear")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("slack")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("discord")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("email")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("webhook")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardEventHandlers")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("integration", serde_json::json!("http")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("work"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("deploy"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("work"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("deploy"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("work"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("deploy"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("work"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardFlow")),
            (
                "inputs",
                object(vec![("boardId", serde_json::json!("deploy"))]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!("work")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!("deploy")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("custom")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!("custom")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!("work")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![(
                        "stages",
                        serde_json::Value::Array(vec![serde_json::json!("building")]),
                    )]),
                )]),
            ),
            ("output", serde_json::json!("work")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("stages", serde_json::Value::Array(vec![])),
                    ]),
                )]),
            ),
            ("output", serde_json::json!("work")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            (
                "inputs",
                object(vec![("item", object(vec![("workItem", object(vec![]))]))]),
            ),
            ("output", serde_json::json!("work")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardForWorkItem")),
            ("inputs", object(vec![("item", object(vec![]))])),
            ("output", serde_json::json!("work")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boundChangeRequestNumber")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![(
                                        "githubPullRequestNumber",
                                        serde_json::json!(42),
                                    )]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("intake")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("triage", serde_json::json!("planning")),
                    ("pullRequestReview", serde_json::json!("pr-review")),
                    ("build", serde_json::json!("building")),
                    ("buildRole", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("initialPhase", serde_json::json!("queued")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/linear-issue-123")),
                ]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/linear-issue-123")),
                ]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/linear-issue-123")),
                ]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/linear-issue-123")),
                ]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/other")),
                ]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/other")),
                ]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/other")),
                ]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("cardOwnsBranch")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("branch", serde_json::json!("feature/other")),
                ]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(true)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("deploy")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        ("item", serde_json::json!(null)),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("eventBoardId")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "item",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                            ]),
                        ),
                        ("pullRequestIntake", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("linear-issue")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("linear-issue")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("linear-issue")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasPullRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                        ("source", serde_json::json!("linear-issue")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                            ("reviewVerdict", serde_json::json!("approved")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                            ("reviewVerdict", serde_json::json!("approved")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                            ("reviewVerdict", serde_json::json!("approved")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                            ("reviewVerdict", serde_json::json!("approved")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("hasRecordedVerdict")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![(
                                "sources",
                                serde_json::Value::Array(vec![object(vec![
                                    ("sourceType", serde_json::json!("pull-request")),
                                    (
                                        "metadata",
                                        object(vec![
                                            ("githubPullRequestNumber", serde_json::json!(10)),
                                            ("status", serde_json::json!("open")),
                                        ]),
                                    ),
                                ])]),
                            )]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("intakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![
                    ("board", serde_json::json!("work")),
                    ("initialPhase", serde_json::json!("intake")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("pr-review"))]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("pr-review"))]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("building"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("building"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("planning"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("planning"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("intake"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isPullRequestReviewPhase")),
            (
                "inputs",
                object(vec![("stage", serde_json::json!("intake"))]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("intake")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("intake")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("isTerminalWorkItem")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(true)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(null)),
                ]),
            ),
            ("output", serde_json::json!(2)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(null)),
                ]),
            ),
            ("output", serde_json::json!(2)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(100)),
                ]),
            ),
            ("output", serde_json::json!(2)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(2)),
                ]),
            ),
            ("output", serde_json::json!(100)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(null)),
                ]),
            ),
            ("output", serde_json::json!(2)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(null)),
                ]),
            ),
            ("output", serde_json::json!(2)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(100)),
                ]),
            ),
            ("output", serde_json::json!(2)),
        ]),
        object(vec![
            ("fn", serde_json::json!("newestOwnedOpenPullRequestNumber")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![(
                                    "sources",
                                    serde_json::Value::Array(vec![
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(100),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                        object(vec![
                                            ("sourceType", serde_json::json!("pull-request")),
                                            (
                                                "metadata",
                                                object(vec![
                                                    (
                                                        "githubPullRequestNumber",
                                                        serde_json::json!(2),
                                                    ),
                                                    ("status", serde_json::json!("open")),
                                                    (
                                                        "headBranch",
                                                        serde_json::json!(
                                                            "feature/linear-issue-123"
                                                        ),
                                                    ),
                                                ]),
                                            ),
                                        ]),
                                    ]),
                                )]),
                            ),
                            ("metadata", object(vec![])),
                            (
                                "sessions",
                                object(vec![(
                                    "s1",
                                    object(vec![(
                                        "branch",
                                        serde_json::json!("feature/linear-issue-123"),
                                    )]),
                                )]),
                            ),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("except", serde_json::json!(2)),
                ]),
            ),
            ("output", serde_json::json!(100)),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("planning")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("planning")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("building")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("building")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("pr-review")),
                ]),
            ),
            (
                "output",
                serde_json::json!(
                    "PR review holds only cards with a pull request; this work item enters it once a pull request is attached to it."
                ),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("pr-review")),
                ]),
            ),
            (
                "output",
                serde_json::json!(
                    "PR review holds only cards with a pull request; this work item enters it once a pull request is attached to it."
                ),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("pullRequestCardRejection")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "card",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                            ("source", serde_json::json!("github-pr")),
                        ]),
                    ),
                    ("toStage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("completed")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("completed")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("canceled")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("canceled")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("completed")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("completed")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("canceled")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardClosure")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("closed", serde_json::json!("canceled")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("boardTitle", serde_json::json!("work")),
                    (
                        "completed",
                        object(vec![
                            ("phase", serde_json::json!("done")),
                            ("title", serde_json::json!("Done")),
                        ]),
                    ),
                    (
                        "canceled",
                        object(vec![
                            ("phase", serde_json::json!("canceled")),
                            ("title", serde_json::json!("Canceled")),
                        ]),
                    ),
                    ("itemTerminal", serde_json::json!(false)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewedChangeRequest")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![
                                ("sources", serde_json::Value::Array(vec![])),
                                (
                                    "metadata",
                                    object(vec![
                                        ("githubPullRequestNumber", serde_json::json!(42)),
                                        ("headBranch", serde_json::json!("feat/x")),
                                    ]),
                                ),
                            ]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                        ("source", serde_json::json!("github-pr")),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("provider", serde_json::json!("github")),
                    ("number", serde_json::json!(42)),
                    ("url", serde_json::json!("https://github.com/r/r/pull/42")),
                    ("headBranch", serde_json::json!("feat/x")),
                    ("standalone", serde_json::json!(true)),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("reviewsPullRequest")),
            (
                "inputs",
                object(vec![(
                    "context",
                    object(vec![
                        (
                            "card",
                            object(vec![
                                ("board", serde_json::json!("work")),
                                (
                                    "stages",
                                    serde_json::Value::Array(vec![serde_json::json!("building")]),
                                ),
                                (
                                    "workItem",
                                    object(vec![("sources", serde_json::Value::Array(vec![]))]),
                                ),
                                ("metadata", object(vec![])),
                                ("sessions", object(vec![])),
                                ("url", serde_json::json!(null)),
                                ("source", serde_json::json!("github-pr")),
                            ]),
                        ),
                        ("board", serde_json::json!("work")),
                    ]),
                )]),
            ),
            ("output", serde_json::json!(false)),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("building")),
                        ("kind", serde_json::json!("working")),
                        ("context", serde_json::json!("builder")),
                        ("role", serde_json::json!("builder")),
                        (
                            "nextPhases",
                            serde_json::Value::Array(vec![
                                serde_json::json!("pr-review"),
                                serde_json::json!("done"),
                                serde_json::json!("canceled"),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("planning")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("planning")),
                        ("kind", serde_json::json!("working")),
                        ("context", serde_json::json!("planner")),
                        ("role", serde_json::json!("planner")),
                        (
                            "nextPhases",
                            serde_json::Value::Array(vec![
                                serde_json::json!("building"),
                                serde_json::json!("pr-review"),
                                serde_json::json!("done"),
                                serde_json::json!("canceled"),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("intake")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("intake")),
                        ("kind", serde_json::json!("resting")),
                        (
                            "nextPhases",
                            serde_json::Value::Array(vec![
                                serde_json::json!("planning"),
                                serde_json::json!("pr-review"),
                                serde_json::json!("done"),
                                serde_json::json!("canceled"),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("pr-review")),
                        ("kind", serde_json::json!("working")),
                        ("context", serde_json::json!("review")),
                        ("role", serde_json::json!("review")),
                        (
                            "nextPhases",
                            serde_json::Value::Array(vec![
                                serde_json::json!("building"),
                                serde_json::json!("done"),
                                serde_json::json!("canceled"),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("stages", serde_json::Value::Array(vec![])),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", object(vec![])),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![
                                serde_json::json!("building"),
                                serde_json::json!("pr-review"),
                            ]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            ("output", object(vec![])),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("deploying")),
                        ("kind", serde_json::json!("working")),
                        ("context", serde_json::json!("deploy")),
                        ("role", serde_json::json!("deploy")),
                        (
                            "nextPhases",
                            serde_json::Value::Array(vec![
                                serde_json::json!("done"),
                                serde_json::json!("canceled"),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("done")),
                        ("kind", serde_json::json!("terminal")),
                        ("nextPhases", serde_json::Value::Array(vec![])),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("github-pr")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("github-pr:42")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("42")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("github-pr")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("github-pr:43")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("43")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("linear-issue")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("linear:123")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("linear:123")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("linear-issue")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("linear:124")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("linear:124")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("gitlab-mr")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("gitlab:55")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("gitlab:55")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("gitlab-mr")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("gitlab:56")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("gitlab:56")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("jira")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("jira:PROJ-1")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("PROJ-1")),
        ]),
        object(vec![
            ("fn", serde_json::json!("sourceExternalId")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    (
                        "source",
                        object(vec![
                            ("sourceType", serde_json::json!("jira")),
                            ("workspaceId", serde_json::json!("")),
                            ("externalId", serde_json::json!("jira:PROJ-2")),
                        ]),
                    ),
                ]),
            ),
            ("output", serde_json::json!("PROJ-2")),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("work")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("work")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("work")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("work")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("deploy")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("deploy")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("deploy")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardClosure")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "boardClosure",
                    object(vec![
                        ("boardTitle", serde_json::json!("deploy")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("itemTerminal", serde_json::json!(false)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("intake")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("triage", serde_json::json!("planning")),
                        ("pullRequestReview", serde_json::json!("pr-review")),
                        ("build", serde_json::json!("building")),
                        ("buildRole", serde_json::json!("builder")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("intake")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("triage", serde_json::json!("planning")),
                        ("pullRequestReview", serde_json::json!("pr-review")),
                        ("build", serde_json::json!("building")),
                        ("buildRole", serde_json::json!("builder")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("intake")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("triage", serde_json::json!("planning")),
                        ("pullRequestReview", serde_json::json!("pr-review")),
                        ("build", serde_json::json!("building")),
                        ("buildRole", serde_json::json!("builder")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("intake")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                        ("triage", serde_json::json!("planning")),
                        ("pullRequestReview", serde_json::json!("pr-review")),
                        ("build", serde_json::json!("building")),
                        ("buildRole", serde_json::json!("builder")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("queued")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("queued")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("queued")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withBoardFlow")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "flow",
                    object(vec![
                        ("initialPhase", serde_json::json!("queued")),
                        (
                            "completed",
                            object(vec![
                                ("phase", serde_json::json!("done")),
                                ("title", serde_json::json!("Done")),
                            ]),
                        ),
                        (
                            "canceled",
                            object(vec![
                                ("phase", serde_json::json!("canceled")),
                                ("title", serde_json::json!("Canceled")),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("withIntakeTarget")),
            ("inputs", object(vec![("boards", serde_json::json!(true))])),
            (
                "output",
                object(vec![(
                    "intake",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        ("initialPhase", serde_json::json!("intake")),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_plan")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_build")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_review")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_deploy")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_test")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_lint")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_format")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("intake")),
                ]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("resting"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("planning")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("planner")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("building")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("pr-review")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("review")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("done")),
                ]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("canceled")),
                ]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("phase", serde_json::json!("unknown")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("deploy")),
                    ("phase", serde_json::json!("queued")),
                ]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("resting"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("deploy")),
                    ("phase", serde_json::json!("deploying")),
                ]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("deploy")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("deploy")),
                    ("phase", serde_json::json!("done")),
                ]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("deploy")),
                    ("phase", serde_json::json!("canceled")),
                ]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("deploy")),
                    ("phase", serde_json::json!("unknown")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolvePhaseSemantics")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("missing")),
                    ("phase", serde_json::json!("unknown")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("intake")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("resting"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("planning")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("planner")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("builder")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("review")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("queued")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("resting"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("kind", serde_json::json!("working")),
                    ("role", serde_json::json!("deploy")),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![("kind", serde_json::json!("terminal"))]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("missing")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("stages", serde_json::Value::Array(vec![])),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("workItemPhaseSemantics")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![
                                serde_json::json!("intake"),
                                serde_json::json!("done"),
                            ]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("intake")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("intake")),
                    ("kind", serde_json::json!("resting")),
                    (
                        "nextPhases",
                        serde_json::Value::Array(vec![
                            serde_json::json!("planning"),
                            serde_json::json!("pr-review"),
                            serde_json::json!("done"),
                            serde_json::json!("canceled"),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("done")),
                    ("kind", serde_json::json!("terminal")),
                    ("nextPhases", serde_json::Value::Array(vec![])),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("canceled")),
                    ("kind", serde_json::json!("terminal")),
                    ("nextPhases", serde_json::Value::Array(vec![])),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("planning")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("planning")),
                    ("kind", serde_json::json!("working")),
                    ("context", serde_json::json!("planner")),
                    ("role", serde_json::json!("planner")),
                    (
                        "nextPhases",
                        serde_json::Value::Array(vec![
                            serde_json::json!("building"),
                            serde_json::json!("pr-review"),
                            serde_json::json!("done"),
                            serde_json::json!("canceled"),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("building")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("building")),
                    ("kind", serde_json::json!("working")),
                    ("context", serde_json::json!("builder")),
                    ("role", serde_json::json!("builder")),
                    (
                        "nextPhases",
                        serde_json::Value::Array(vec![
                            serde_json::json!("pr-review"),
                            serde_json::json!("done"),
                            serde_json::json!("canceled"),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("pr-review")),
                    ("kind", serde_json::json!("working")),
                    ("context", serde_json::json!("review")),
                    ("role", serde_json::json!("review")),
                    (
                        "nextPhases",
                        serde_json::Value::Array(vec![
                            serde_json::json!("building"),
                            serde_json::json!("done"),
                            serde_json::json!("canceled"),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("queued")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("queued")),
                    ("kind", serde_json::json!("resting")),
                    (
                        "nextPhases",
                        serde_json::Value::Array(vec![
                            serde_json::json!("deploying"),
                            serde_json::json!("done"),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("deploying")),
                    ("kind", serde_json::json!("working")),
                    ("context", serde_json::json!("deploy")),
                    ("role", serde_json::json!("deploy")),
                    (
                        "nextPhases",
                        serde_json::Value::Array(vec![
                            serde_json::json!("done"),
                            serde_json::json!("canceled"),
                        ]),
                    ),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("done")),
                    ("kind", serde_json::json!("terminal")),
                    ("nextPhases", serde_json::Value::Array(vec![])),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![
                    ("id", serde_json::json!("canceled")),
                    ("kind", serde_json::json!("terminal")),
                    ("nextPhases", serde_json::Value::Array(vec![])),
                ]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("missing")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("stages", serde_json::Value::Array(vec![])),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseContext")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        (
                            "stages",
                            serde_json::Value::Array(vec![
                                serde_json::json!("intake"),
                                serde_json::json!("done"),
                            ]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("intake")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("intake")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("intake")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("intake")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("intake")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("intake")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("planning")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("planning")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("building")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("work")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("building")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("pr-review")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("pr-review")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("queued")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("queued")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("queued")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("queued")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("queued")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("queued")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("deploying")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("deploy")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("unknown")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("missing")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("missing")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("missing")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("missing")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("missing")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("board", serde_json::json!("missing")),
                            (
                                "stages",
                                serde_json::Value::Array(vec![serde_json::json!("done")]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("stages", serde_json::Value::Array(vec![])),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("stages", serde_json::Value::Array(vec![])),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("stages", serde_json::Value::Array(vec![])),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("stages", serde_json::Value::Array(vec![])),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("stages", serde_json::Value::Array(vec![])),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            ("stages", serde_json::Value::Array(vec![])),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![
                                    serde_json::json!("intake"),
                                    serde_json::json!("done"),
                                ]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("intake")),
                ]),
            ),
            ("output", serde_json::json!("queued")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![
                                    serde_json::json!("intake"),
                                    serde_json::json!("done"),
                                ]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("done")),
                ]),
            ),
            ("output", serde_json::json!("completed")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![
                                    serde_json::json!("intake"),
                                    serde_json::json!("done"),
                                ]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("canceled")),
                ]),
            ),
            ("output", serde_json::json!("canceled")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![
                                    serde_json::json!("intake"),
                                    serde_json::json!("done"),
                                ]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("queued")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![
                                    serde_json::json!("intake"),
                                    serde_json::json!("done"),
                                ]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("deploying")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("boardPhaseOutcomes")),
            (
                "inputs",
                object(vec![
                    (
                        "item",
                        object(vec![
                            (
                                "stages",
                                serde_json::Value::Array(vec![
                                    serde_json::json!("intake"),
                                    serde_json::json!("done"),
                                ]),
                            ),
                            (
                                "workItem",
                                object(vec![("sources", serde_json::Value::Array(vec![]))]),
                            ),
                            ("metadata", object(vec![])),
                            ("sessions", object(vec![])),
                            ("url", serde_json::json!(null)),
                        ]),
                    ),
                    ("stage", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!("pipeline")),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("work")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("canceled")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("canceled")),
                        ("kind", serde_json::json!("terminal")),
                        ("nextPhases", serde_json::Value::Array(vec![])),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("queued")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("queued")),
                        ("kind", serde_json::json!("resting")),
                        (
                            "nextPhases",
                            serde_json::Value::Array(vec![
                                serde_json::json!("deploying"),
                                serde_json::json!("done"),
                            ]),
                        ),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("rulePhaseField")),
            (
                "inputs",
                object(vec![(
                    "item",
                    object(vec![
                        ("board", serde_json::json!("deploy")),
                        (
                            "stages",
                            serde_json::Value::Array(vec![serde_json::json!("done")]),
                        ),
                        (
                            "workItem",
                            object(vec![("sources", serde_json::Value::Array(vec![]))]),
                        ),
                        ("metadata", object(vec![])),
                        ("sessions", object(vec![])),
                        ("url", serde_json::json!(null)),
                    ]),
                )]),
            ),
            (
                "output",
                object(vec![(
                    "phase",
                    object(vec![
                        ("id", serde_json::json!("done")),
                        ("kind", serde_json::json!("terminal")),
                        ("nextPhases", serde_json::Value::Array(vec![])),
                    ]),
                )]),
            ),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("tooled")),
                    ("tool", serde_json::json!("factory_plan")),
                ]),
            ),
            ("output", serde_json::json!("[function onResult]")),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("tooled")),
                    ("tool", serde_json::json!("factory_review")),
                ]),
            ),
            ("output", serde_json::json!("[function onResult]")),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("tooled")),
                    ("tool", serde_json::json!("unknown")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("tooled")),
                    ("tool", serde_json::json!("constructor")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("tooled")),
                    ("tool", serde_json::json!("toString")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("tooled")),
                    ("tool", serde_json::json!("__proto__")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("missing")),
                    ("tool", serde_json::json!("factory_plan")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
        object(vec![
            ("fn", serde_json::json!("resolveBoardToolRule")),
            (
                "inputs",
                object(vec![
                    ("boardId", serde_json::json!("work")),
                    ("tool", serde_json::json!("factory_record_review_verdict")),
                ]),
            ),
            ("output", serde_json::json!(null)),
        ]),
    ]
}
