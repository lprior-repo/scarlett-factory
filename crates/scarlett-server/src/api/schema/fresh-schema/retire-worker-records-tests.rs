use std::error::Error;

use super::Lab;

const RETIREMENT: &str = include_str!("../../../../../../../migrations/0466-retire-worker-records.sql");

async fn seed(lab: &Lab, table: &str, values: &[&str]) -> Result<(), Box<dyn Error>> {
    sqlx::query(&format!("CREATE TABLE public.{table} (key text NOT NULL)"))
        .execute(&lab.pool)
        .await?;
    for value in values {
        sqlx::query(&format!("INSERT INTO public.{table} (key) VALUES ($1)"))
            .bind(value)
            .execute(&lab.pool)
            .await?;
    }
    Ok(())
}

async fn count(lab: &Lab, table: &str) -> Result<i64, Box<dyn Error>> {
    Ok(sqlx::query_scalar(&format!("SELECT count(*) FROM public.{table}"))
        .fetch_one(&lab.pool)
        .await?)
}

async fn exists(lab: &Lab, table: &str) -> Result<bool, Box<dyn Error>> {
    Ok(sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(format!("public.{table}"))
        .fetch_one(&lab.pool)
        .await?)
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn retirement_keeps_the_retired_copy_when_both_copies_are_identical() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("retire_identical").await? else {
        return Ok(());
    };
    seed(&lab, "scarlett_run_record_leases", &["a", "b"]).await?;
    seed(&lab, "retired_scarlett_run_record_leases", &["a", "b"]).await?;
    sqlx::raw_sql(RETIREMENT).execute(&lab.pool).await?;
    assert!(!exists(&lab, "scarlett_run_record_leases").await?);
    assert_eq!(count(&lab, "retired_scarlett_run_record_leases").await?, 2);
    lab.finish().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn retirement_moves_live_rows_over_an_empty_retired_copy() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("retire_empty_retired").await? else {
        return Ok(());
    };
    seed(&lab, "scarlett_run_record_leases", &["a"]).await?;
    seed(&lab, "retired_scarlett_run_record_leases", &[]).await?;
    sqlx::raw_sql(RETIREMENT).execute(&lab.pool).await?;
    assert!(!exists(&lab, "scarlett_run_record_leases").await?);
    assert_eq!(count(&lab, "retired_scarlett_run_record_leases").await?, 1);
    lab.finish().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn retirement_refuses_two_copies_with_differing_rows() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("retire_differing").await? else {
        return Ok(());
    };
    seed(&lab, "scarlett_run_record_leases", &["a"]).await?;
    seed(&lab, "retired_scarlett_run_record_leases", &["b"]).await?;
    let outcome = sqlx::raw_sql(RETIREMENT).execute(&lab.pool).await;
    let Err(error) = outcome else {
        return Err("differing copies must stop the migration".into());
    };
    assert!(error.to_string().contains("reconcile them manually"), "{error}");
    assert_eq!(count(&lab, "scarlett_run_record_leases").await?, 1);
    assert_eq!(count(&lab, "retired_scarlett_run_record_leases").await?, 1);
    lab.finish().await?;
    Ok(())
}
