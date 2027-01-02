use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn native_multiselect_rejects_unknown_and_records_selected_options() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (_server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let project = seed(&pool).await?.project;
    let source = "nodes:\n  wait:\n    step: ask\n    config:\n      question: Choose\n      question_type: multi_select\n      options: [{key: a, label: A}, {key: b, label: B}]\n";
    let run = owner::start_yaml(&pool, &project.to_string(), "typed-native", source, json!({})).await?;
    drive(&db, run).await?;
    let path = format!("/api/flow/{project}/runs/{run}");
    let report = execution_report(&client, &base, &path).await?;
    let question = single(&report, "questions")?;
    let mut body = json!({"execution": field(&report, "execution")?, "firing": field(question, "firing")?, "attempt": field(question, "attempt")?, "value": ["a", "unknown"]});
    post(&client, &base, &path, &body, StatusCode::BAD_REQUEST).await?;
    body["value"] = json!(["a", "b"]);
    post(&client, &base, &path, &body, StatusCode::ACCEPTED).await?;
    drive(&db, run).await?;
    let report = execution_report(&client, &base, &path).await?;
    assert_eq!(field(single(&report, "outcomes")?, "output")?, &json!(["a", "b"]));
    Ok(())
}
