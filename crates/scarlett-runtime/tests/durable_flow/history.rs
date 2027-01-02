use scarlett_runtime::flow::store::{codec, history, types::Record};
use sqlx::PgPool;
use uuid::Uuid;

async fn prepared_run(pool: &PgPool, key: &str, graph: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "history", key, graph, 1, "{\"input\":1}", None).await
}

async fn set_turns(
    pool: &PgPool,
    run_id: Uuid,
    turns: &[(i64, Vec<Record>)],
    next_seq: i64,
) -> Result<(), sqlx::Error> {
    let mut log_bytes = 0_i64;
    for (first_seq, records) in turns {
        let body =
            codec::encode(records).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        log_bytes +=
            i64::try_from(body.len()).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, $2, $3, $4)")
            .bind(run_id).bind(first_seq)
            .bind(i32::try_from(records.len()).map_err(|error| sqlx::Error::Protocol(error.to_string()))?)
            .bind(body).execute(pool).await?;
    }
    sqlx::query("UPDATE flow.run SET next_seq = $2, log_bytes = $3 WHERE run_id = $1")
        .bind(run_id)
        .bind(next_seq)
        .bind(log_bytes)
        .execute(pool)
        .await?;
    Ok(())
}

fn records() -> Vec<Record> {
    vec![
        Record {
            origin: "host".into(),
            body: r#"{ "decimal": 1.2300, "s": " spaced " }"#.into(),
        },
        Record {
            origin: "engine".into(),
            body: "[0, 1.00, 2.500]".into(),
        },
    ]
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn project_histories_remain_ordered_after_lease_turnover() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let a = crate::seed_run(pool, "history-a", "shared", "{}", 1, "{}", None).await?;
    let b = crate::seed_run(pool, "history-b", "shared", "{}", 1, "{}", None).await?;
    assert_ne!(a, b);
    let first = records();
    let second = vec![Record { origin: "host".into(), body: "{\"project\":\"b\"}".into() }];
    set_turns(pool, a, &[(0, first)], 2).await?;
    set_turns(pool, b, &[(0, second)], 1).await?;
    let old = super::lease(pool, a, "history-old").await?;
    let other = super::lease(pool, b, "history-old").await?;
    assert_eq!(history::load(pool, &old).await?.1, records());
    assert_eq!(history::load(pool, &other).await?.1[0].body, "{\"project\":\"b\"}");
    super::expire(pool, old.shard).await?;
    let new = super::lease(pool, a, "history-new").await?;
    assert!(history::load(pool, &old).await.is_err());
    assert_eq!(history::load(pool, &new).await?.1, records());
    let new_other = super::lease(pool, b, "history-new").await?;
    assert_eq!(history::tail(pool, &new_other, 0).await?.len(), 1);
    assert_eq!(history::tail(pool, &new, 1).await?, vec![records().remove(1)]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn load_roundtrips_source_and_binary_turn_records() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = "{ \"z\": 1.2300, \"a\": [2, 3] }";
    let run_id = prepared_run(pool, "roundtrip", graph).await?;
    let expected = records();
    set_turns(pool, run_id, &[(0, records())], 2).await?;
    let lease = super::lease(pool, run_id, "history-roundtrip").await?;
    let (loaded_graph, loaded) = history::load(pool, &lease).await?;
    assert_eq!(loaded_graph, graph);
    assert_eq!(loaded.len(), expected.len());
    for (actual, wanted) in loaded.iter().zip(expected.iter()) {
        assert_eq!(actual.origin, wanted.origin);
        assert_eq!(actual.body, wanted.body);
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn load_rejects_count_and_middle_turn_holes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "holes", "{}").await?;
    set_turns(
        pool,
        run_id,
        &[
            (
                0,
                vec![Record {
                    origin: "host".into(),
                    body: "{}".into(),
                }],
            ),
            (
                3,
                vec![Record {
                    origin: "engine".into(),
                    body: "{}".into(),
                }],
            ),
        ],
        4,
    )
    .await?;
    let lease = super::lease(pool, run_id, "history-holes").await?;
    assert!(history::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn tail_returns_arbitrary_suffix_inside_a_turn() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "tail", "{}").await?;
    let expected = vec![
        Record {
            origin: "host".into(),
            body: r#"{ "decimal": 1.2300, "s": " spaced " }"#.into(),
        },
        Record {
            origin: "engine".into(),
            body: "[0, 1.00, 2.500]".into(),
        },
        Record {
            origin: "host".into(),
            body: r#"{"n":3}"#.into(),
        },
    ];
    set_turns(
        pool,
        run_id,
        &[(
            0,
            vec![
                Record {
                    origin: "host".into(),
                    body: r#"{ "decimal": 1.2300, "s": " spaced " }"#.into(),
                },
                Record {
                    origin: "engine".into(),
                    body: "[0, 1.00, 2.500]".into(),
                },
                Record {
                    origin: "host".into(),
                    body: r#"{"n":3}"#.into(),
                },
            ],
        )],
        3,
    )
    .await?;
    let lease = super::lease(pool, run_id, "history-tail").await?;
    let suffix = history::tail(pool, &lease, 1).await?;
    assert_eq!(suffix.len(), 2);
    assert_eq!(suffix[0].body, expected[1].body);
    assert_eq!(suffix[1].body, expected[2].body);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn load_rejects_graph_body_corruption_and_stale_execution() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "drift", "{\"v\":1}").await?;
    set_turns(
        pool,
        run_id,
        &[(
            0,
            vec![Record {
                origin: "host".into(),
                body: "{}".into(),
            }],
        )],
        1,
    )
    .await?;
    let lease = super::lease(pool, run_id, "history-drift").await?;
    let digest: Vec<u8> = sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query("UPDATE flow.graph SET body = $2 WHERE digest = $1")
        .bind(&digest)
        .bind(super::pack("{\"v\":2}"))
        .execute(pool)
        .await?;
    assert!(history::load(pool, &lease).await.is_err());
    sqlx::query("UPDATE flow.graph SET body = $2 WHERE digest = $1")
        .bind(&digest)
        .bind(vec![1_u8])
        .execute(pool)
        .await?;
    assert!(history::load(pool, &lease).await.is_err());
    sqlx::query("UPDATE flow.run SET execution = 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(history::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn tail_rejects_corrupt_binary_turn() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "tail-corrupt", "{}").await?;
    set_turns(pool, run_id, &[(0, records())], 2).await?;
    let lease = super::lease(pool, run_id, "history-tail-corrupt").await?;
    sqlx::query("UPDATE flow.record SET body = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(vec![0xff_u8, 0x00])
        .execute(pool)
        .await?;
    assert!(history::tail(pool, &lease, 0).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn tail_rejects_execution_and_version_drift() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "tail-drift", "{}").await?;
    set_turns(
        pool,
        run_id,
        &[(
            0,
            vec![Record {
                origin: "host".into(),
                body: "{}".into(),
            }],
        )],
        1,
    )
    .await?;
    let mut lease = super::lease(pool, run_id, "history-tail-drift").await?;
    assert_eq!(history::tail(pool, &lease, 0).await?.len(), 1);
    lease.execution += 1;
    assert!(history::tail(pool, &lease, 0).await.is_err());
    lease.execution -= 1;
    lease.version += 1;
    assert!(history::tail(pool, &lease, 0).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn tail_rejects_same_count_altered_length_with_stale_log_bytes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "tail-length-drift", "{}").await?;
    set_turns(pool, run_id, &[(0, records())], 2).await?;
    let lease = super::lease(pool, run_id, "history-tail-length-drift").await?;
    let original =
        sqlx::query_scalar::<_, Vec<u8>>("SELECT body FROM flow.record WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    let altered = codec::encode(&[
        Record {
            origin: "host".into(),
            body: "{}".into(),
        },
        Record {
            origin: "engine".into(),
            body: "{}".into(),
        },
    ])
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    assert_eq!(
        codec::decode(&original)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
            .len(),
        2
    );
    assert_ne!(original.len(), altered.len());
    sqlx::query("UPDATE flow.record SET body = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(altered)
        .execute(pool)
        .await?;
    let result = history::tail(pool, &lease, 0).await;
    assert!(result.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn tail_rejects_shorter_second_turn_with_stale_log_bytes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "tail-second-length-drift", "{}").await?;
    let turns = [(0, records()), (2, records()), (4, records())];
    set_turns(pool, run_id, &turns, 6).await?;
    let lease = super::lease(pool, run_id, "history-tail-second-length-drift").await?;
    let mut shorter = records();
    shorter[0].body = "{}".into();
    let altered = codec::encode(&shorter)?;
    assert!(altered.len() < codec::encode(&turns[1].1)?.len());
    let expected: Vec<_> = turns.into_iter().flat_map(|(_, batch)| batch).collect();
    for cut in 0..=expected.len() {
        assert_eq!(
            history::tail(pool, &lease, cut as i64).await?,
            expected[cut..]
        );
    }
    sqlx::query("UPDATE flow.record SET body = $2 WHERE run_id = $1 AND first_seq = 2")
        .bind(run_id)
        .bind(altered)
        .execute(pool)
        .await?;
    for cut in 0..=lease.next_seq {
        assert!(
            matches!(
                history::tail(pool, &lease, cut).await,
                Err(sqlx::Error::Protocol(message)) if message == "log byte count mismatch"
            ),
            "expected byte mismatch at cut {cut}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn tail_rejects_same_length_corruption_in_skipped_prefix() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "tail-prefix-corrupt", "{}").await?;
    set_turns(pool, run_id, &[(0, records()), (2, records())], 4).await?;
    let lease = super::lease(pool, run_id, "history-tail-prefix-corrupt").await?;
    sqlx::query(
        "UPDATE flow.record SET body = set_byte(body, 0, get_byte(body, 0) # 1)
         WHERE run_id = $1 AND first_seq = 0",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    for cut in 2..=4 {
        assert!(history::tail(pool, &lease, cut).await.is_err(), "cut {cut}");
    }
    Ok(())
}
