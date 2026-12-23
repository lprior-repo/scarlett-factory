mod support;

use mastra_pg::memory_semantic_hydration::{
    CandidateHit, ContextRange, MAX_CONTEXT_MESSAGES, MAX_SELECTED_MESSAGES, hydrate_selected,
};

const SCHEMA: &str = r#"
CREATE TABLE public.mastra_messages (
    id text PRIMARY KEY,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone,
    "resourceId" text
);
CREATE TABLE public.mastra_threads (
    id text PRIMARY KEY,
    "resourceId" text NOT NULL,
    title text NOT NULL
);
"#;

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn hydrates_only_exact_owned_canonical_messages_with_bounded_thread_context()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        sqlx::query(
            r#"INSERT INTO public.mastra_threads (id, "resourceId", title)
               VALUES ('thread-a', 'resource-a', 'Canonical thread'),
                      ('thread-b', 'resource-b', 'Other resource thread')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.mastra_messages
               (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES
                 ('older-before', 'thread-a', 'older but out of range', 'user', 'text', '2025-12-31 23:59:59', '2025-12-31 23:59:59+00', 'resource-a'),
                 ('before', 'thread-a', '{"format":2,"parts":[{"type":"text","text":"before text"}]}', 'user', 'text', '2026-01-01 00:00:00', '2026-01-01 00:00:00+00', 'resource-a'),
                 ('foreign-nearest-before', 'thread-a', 'foreign body', 'user', 'text', '2026-01-01 00:00:00.500', '2026-01-01 00:00:00.500+00', 'resource-b'),
                 ('selected-a', 'thread-a', '{"format":2,"parts":[{"type":"image"},{"type":"text","text":"canonical selected text"}]}', 'assistant', 'text', '2026-01-01 00:00:01', '2026-01-01 00:00:01+00', 'resource-a'),
                 ('after', 'thread-a', 'following text', 'user', 'text', '2026-01-01 00:00:02', '2026-01-01 00:00:02+00', 'resource-a'),
                 ('wrong-resource', 'thread-a', 'foreign body', 'user', 'text', '2026-01-01 00:00:03', '2026-01-01 00:00:03+00', 'resource-b'),
                 ('wrong-thread-owner', 'thread-b', 'mismatched body', 'user', 'text', '2026-01-01 00:00:04', '2026-01-01 00:00:04+00', 'resource-a'),
                 ('hidden', 'thread-a', '{"format":2,"parts":[{"type":"image"}]}', 'assistant', 'text', '2026-01-01 00:00:05', '2026-01-01 00:00:05+00', 'resource-a'),
                 ('tool', 'thread-a', 'tool result', 'tool', 'tool', '2026-01-01 00:00:06', '2026-01-01 00:00:06+00', 'resource-a')"#,
        )
        .execute(&pool)
        .await?;

        let hits = hydrate_selected(
            &pool,
            "resource-a",
            None,
            &[
                CandidateHit { id: "wrong-resource".to_owned(), score: Some(0.99) },
                CandidateHit { id: "wrong-thread-owner".to_owned(), score: Some(0.98) },
                CandidateHit { id: "hidden".to_owned(), score: Some(0.97) },
                CandidateHit { id: "tool".to_owned(), score: Some(0.96) },
                CandidateHit { id: "selected-a".to_owned(), score: Some(0.91) },
                CandidateHit { id: "selected-a".to_owned(), score: Some(0.50) },
                CandidateHit { id: "missing".to_owned(), score: Some(0.40) },
            ],
            ContextRange { before: 1, after: 1 },
        )
        .await?;

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message.id, "selected-a");
        assert_eq!(hits[0].message.resource_id, "resource-a");
        assert_eq!(hits[0].message.thread_id, "thread-a");
        assert_eq!(hits[0].message.content["parts"][1]["text"], "canonical selected text");
        assert_eq!(hits[0].thread.title, "Canonical thread");
        assert_eq!(hits[0].score, Some(0.91));
        assert_eq!(hits[0].before.len(), 1);
        assert_eq!(hits[0].before[0].id, "before");
        assert_eq!(hits[0].before[0].resource_id, "resource-a");
        assert_eq!(hits[0].after.len(), 1);
        assert_eq!(hits[0].after[0].id, "after");
        assert!(hits[0].before.iter().chain(&hits[0].after).all(|message| {
            message.resource_id == "resource-a" && message.thread_id == "thread-a"
        }));
        assert!(hydrate_selected(
            &pool,
            "resource-a",
            Some("thread-b"),
            &[CandidateHit { id: "selected-a".to_owned(), score: None }],
            ContextRange::default(),
        )
        .await?
        .is_empty());
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn hydration_enforces_candidate_and_context_bounds_before_querying()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        let candidates = (0..=MAX_SELECTED_MESSAGES)
            .map(|index| CandidateHit { id: format!("message-{index}"), score: None })
            .collect::<Vec<_>>();
        assert!(hydrate_selected(
            &pool,
            "resource",
            None,
            &candidates,
            ContextRange::default(),
        )
        .await
        .is_err());
        assert!(hydrate_selected(
            &pool,
            "resource",
            None,
            &[],
            ContextRange { before: MAX_CONTEXT_MESSAGES + 1, after: 0 },
        )
        .await
        .is_err());
        Ok(())
    })
    .await
}
