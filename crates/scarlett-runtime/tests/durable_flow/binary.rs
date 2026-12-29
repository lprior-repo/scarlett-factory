use scarlett_runtime::flow::store::{
    codec, history, runs, turn,
    types::{Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn prepared_run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(
        pool,
        "binary",
        key,
        "{ \"graph\": [1, 2.5000], \"text\": \" spaced \" }",
        1,
        "{\"input\":true}",
        None,
    )
    .await
}

#[test]
fn record_codec_preserves_payload_spelling_length_and_origin() -> Result<(), sqlx::Error> {
    let records = vec![
        Record {
            origin: "host".to_owned(),
            body: "{\"amount\":1.2300,\"text\":\" spaced \"}".to_owned(),
        },
        Record {
            origin: "engine".to_owned(),
            body: "[0,1.00,2.500]".to_owned(),
        },
    ];
    let packed = codec::encode(&records)?;
    let unpacked = codec::decode(&packed)?;
    assert_eq!(unpacked, records);
    assert_eq!(unpacked[0].body.len(), records[0].body.len());
    assert_eq!(unpacked[1].body.len(), records[1].body.len());
    assert_eq!(unpacked[0].origin, "host");
    assert_eq!(unpacked[1].origin, "engine");
    assert_ne!(unpacked[0].body, "{\"amount\":1.23,\"text\":\" spaced \"}");
    Ok(())
}

#[test]
fn codec_roundtrips_two_maximum_payloads_and_rejects_oversize() -> Result<(), sqlx::Error> {
    let max = scarlett_runtime::flow::store::types::MAX_PAYLOAD;
    let body_a = format!("\"{}\"", "a".repeat(max - 2));
    let body_b = format!("\"{}\"", "b".repeat(max - 2));
    assert_eq!(body_a.len(), max);
    assert_eq!(body_b.len(), max);
    let records = vec![
        Record {
            origin: "host".to_owned(),
            body: body_a.clone(),
        },
        Record {
            origin: "engine".to_owned(),
            body: body_b.clone(),
        },
    ];
    let packed = codec::encode(&records)?;
    let decoded = codec::decode(&packed)?;
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].body, body_a);
    assert_eq!(decoded[1].body, body_b);

    let oversized = format!("\"{}\"", "x".repeat(max - 1));
    assert_eq!(oversized.len(), max + 1);
    let error = codec::encode(&[Record {
        origin: "host".to_owned(),
        body: oversized,
    }]);
    assert!(error.is_err());
    Ok(())
}

#[test]
fn codec_roundtrips_decoder_bound_records_with_exact_payloads() -> Result<(), sqlx::Error> {
    let body = format!("\"{}\"", "x".repeat(668));
    assert_eq!(body.len(), 670);
    let records: Vec<Record> = (0..100_000)
        .map(|_| Record {
            origin: "engine".to_owned(),
            body: body.clone(),
        })
        .collect();
    let packed = codec::encode(&records)?;
    let decoded = codec::decode(&packed)?;
    assert_eq!(decoded.len(), 100_000);
    for record in decoded {
        assert_eq!(record.origin, "engine");
        assert_eq!(record.body, body);
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn one_multi_record_turn_is_one_bytea_row() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "one-turn").await?;
    let lease = super::lease(pool, run_id, "binary-turn").await?;
    let records = vec![
        Record {
            origin: "host".to_owned(),
            body: "{\"n\":1,\"decimal\":1.2300}".to_owned(),
        },
        Record {
            origin: "engine".to_owned(),
            body: "{\"n\":2,\"decimal\":2.500}".to_owned(),
        },
        Record {
            origin: "host".to_owned(),
            body: "[true,false,null]".to_owned(),
        },
    ];
    let expected_count = records.len() as i64;
    let mut save = Save::default();
    save.records = records;
    let expected_bytes = codec::encode(&save.records)?.len() as i64;
    assert!(turn::save(pool, &lease, &save).await?);

    let rows = sqlx::query(
        "SELECT count, body, octet_length(body) AS body_len FROM flow.record WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 1);
    let count: i32 = rows[0].try_get("count")?;
    let body: Vec<u8> = rows[0].try_get("body")?;
    let body_len: i32 = rows[0].try_get("body_len")?;
    assert_eq!(count, expected_count as i32);
    assert_eq!(body_len as usize, body.len());
    assert_eq!(body_len as i64, expected_bytes);
    let logical_bytes: i64 = [
        "{\"n\":1,\"decimal\":1.2300}",
        "{\"n\":2,\"decimal\":2.500}",
        "[true,false,null]",
    ]
    .iter()
    .map(|body| body.len() as i64)
    .sum();
    assert!(body_len as i64 > logical_bytes);
    let decoded = codec::decode(&body)?;
    assert_eq!(decoded.len(), expected_count as usize);
    assert_eq!(decoded[0].origin, "host");
    assert_eq!(decoded[0].body, "{\"n\":1,\"decimal\":1.2300}");
    assert_eq!(decoded[1].origin, "engine");
    assert_eq!(decoded[1].body, "{\"n\":2,\"decimal\":2.500}");
    assert_eq!(decoded[2].origin, "host");
    assert_eq!(decoded[2].body, "[true,false,null]");

    let stored_next: i64 = sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let stored_bytes: i64 = sqlx::query_scalar("SELECT log_bytes FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(stored_next, expected_count);
    assert_eq!(stored_bytes, expected_bytes);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn malformed_binary_log_refuses_to_load() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "malformed").await?;
    let lease = super::lease(pool, run_id, "binary-malformed").await?;
    let mut save = Save::default();
    save.records.push(Record {
        origin: "host".to_owned(),
        body: "{\"ok\":true}".to_owned(),
    });
    assert!(turn::save(pool, &lease, &save).await?);

    sqlx::query("UPDATE flow.record SET body = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(vec![0xff_u8, 0x00, 0x7f_u8])
        .execute(pool)
        .await?;
    assert!(history::load(pool, &lease).await.is_err());
    assert!(history::tail(pool, &lease, 0).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn framed_history_boundary_and_truncation_fail_closed() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "count-boundary").await?;
    let mut lease = super::lease(pool, run_id, "binary-boundary").await?;
    let mut save = Save::default();
    save.records = (0..100_000)
        .map(|_| Record {
            origin: "engine".to_owned(),
            body: "{}".to_owned(),
        })
        .collect();
    assert!(turn::save(pool, &lease, &save).await?);
    lease.next_seq = 100_000;
    assert_eq!(history::load(pool, &lease).await?.1.len(), 100_000);

    let over_run = prepared_run(pool, "count-over-boundary").await?;
    let over_lease = super::lease(pool, over_run, "binary-boundary").await?;
    let mut over_save = Save::default();
    over_save.records = (0..100_001)
        .map(|_| Record {
            origin: "engine".to_owned(),
            body: "{}".to_owned(),
        })
        .collect();
    assert!(turn::save(pool, &over_lease, &over_save).await.is_err());

    let body: Vec<u8> = sqlx::query_scalar("SELECT body FROM flow.record WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query("UPDATE flow.record SET body = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(&body[..body.len() - 1])
        .execute(pool)
        .await?;
    assert!(history::load(pool, &lease).await.is_err());
    assert!(history::tail(pool, &lease, 0).await.is_err());
    Ok(())
}
