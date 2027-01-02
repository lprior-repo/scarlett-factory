use super::*;

async fn timeline_fixture() -> TestResult<Fixture> {
    let fixture = fixture().await?;
    local_scope(&fixture, "timeline", None, "Timeline").await?;
    page(&fixture, "channel", Some("timeline"), "timeline", "Channel").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','channel','timeline')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    Ok(fixture)
}

#[tokio::test]
async fn knowledge_sequence_cursor_keeps_pre_epoch_sub_millisecond_rows() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','a','channel','a','1969-12-31T23:59:59.999600Z'),('local',$1,'main','z','channel','z','1969-12-31T23:59:59.999700Z'),('local',$1,'main','b','channel','b','1970-01-01T00:00:00.000200Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let ascending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(walk_ids(&ascending), vec!["a", "z", "b"]);
    assert_eq!(ascending[0]["occurredAt"], "1969-12-31T23:59:59.999Z");
    assert_eq!(ascending[1]["occurredAt"], "1969-12-31T23:59:59.999Z");
    assert_eq!(ascending[2]["occurredAt"], "1970-01-01T00:00:00.000Z");
    assert_eq!(ascending[0]["nextCursor"], "t-1_a");
    assert_eq!(ascending[1]["nextCursor"], "t-1_z");
    assert_eq!(ascending[2]["nextCursor"], Value::Null);
    let descending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=desc",
    )
    .await?;
    assert_eq!(walk_ids(&descending), vec!["b", "z", "a"]);
    assert_eq!(descending[0]["nextCursor"], "t0_b");
    assert_eq!(descending[1]["nextCursor"], "t-1_z");
    assert_eq!(descending[2]["nextCursor"], Value::Null);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?itemId=a",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["occurredAt"], "1969-12-31T23:59:59.999Z");
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_orders_pre_epoch_rows_before_epoch_ties() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','a','channel','a','1970-01-01T00:00:00Z'),('local',$1,'main','z','channel','z','1969-12-31T23:59:59.999600Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let ascending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(walk_ids(&ascending), vec!["z", "a"]);
    assert_eq!(ascending[0]["nextCursor"], "t-1_z");
    assert_eq!(ascending[1]["nextCursor"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_range_uses_the_same_millisecond_key_as_cursors() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','neg','channel','neg','1969-12-31T23:59:59.998100Z'),('local',$1,'main','zero','channel','zero','1970-01-01T00:00:00.000200Z'),('local',$1,'main','pos','channel','pos','2026-01-01T00:00:00.000200Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["zero", "pos"]
    );
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&until=1970-01-01T00%3A00%3A00Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "neg");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=1969-12-31T23%3A59%3A59.998600Z&until=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "neg");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["occurredAt"], "1969-12-31T23:59:59.998Z");
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=2026-01-01T00%3A00%3A00Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(body["items"][0]["id"], "pos");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_range_boundary_matches_the_floored_item_key() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','edge','channel','edge','1969-12-31T23:59:59.999000Z'),('local',$1,'main','older','channel','older','1969-12-31T23:59:59.998600Z')")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&until=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(walk_ids(body["items"].as_array().unwrap()), vec!["older"]);
    let (status, body) = request(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?order=asc&since=1969-12-31T23%3A59%3A59.999600Z",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(walk_ids(body["items"].as_array().unwrap()), vec!["edge"]);
    assert_eq!(body["items"][0]["occurredAt"], "1969-12-31T23:59:59.999Z");
    Ok(())
}

#[tokio::test]
async fn knowledge_sequence_null_dates_follow_millisecond_ties_in_both_directions() -> TestResult {
    let fixture = timeline_fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at) VALUES ('local',$1,'main','a','channel','a','1970-01-01T00:00:00.000200Z'),('local',$1,'main','b','channel','b','1970-01-01T00:00:00.000400Z'),('local',$1,'main','n1','channel','n1',NULL),('local',$1,'main','n2','channel','n2',NULL)")
        .bind(&fixture.project)
        .execute(&fixture.pool)
        .await?;
    let ascending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=asc",
    )
    .await?;
    assert_eq!(walk_ids(&ascending), vec!["a", "b", "n1", "n2"]);
    assert_eq!(ascending[0]["nextCursor"], "t0_a");
    assert_eq!(ascending[2]["nextCursor"], "nn1");
    assert_eq!(ascending[3]["nextCursor"], Value::Null);
    let descending = sequence_walk(
        &fixture,
        "/api/knowledge/main/pages/channel/sequence?limit=1&order=desc",
    )
    .await?;
    assert_eq!(walk_ids(&descending), vec!["n2", "n1", "b", "a"]);
    assert_eq!(descending[0]["nextCursor"], "nn2");
    assert_eq!(descending[2]["nextCursor"], "t0_b");
    Ok(())
}
