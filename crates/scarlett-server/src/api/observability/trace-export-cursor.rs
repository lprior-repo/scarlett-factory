use sqlx::PgPool;

pub(super) async fn load(pool: &PgPool, destination: &str) -> sqlx::Result<(String, i64)> {
    sqlx::query("INSERT INTO public.scarlett_trace_export_cursors (destination, xact_id, cursor_id)
        VALUES ($1, '0', 0) ON CONFLICT (destination) DO NOTHING")
        .bind(destination).execute(pool).await?;
    sqlx::query_as("SELECT xact_id, cursor_id FROM public.scarlett_trace_export_cursors
        WHERE destination = $1")
        .bind(destination).fetch_one(pool).await
}

pub(super) async fn save(pool: &PgPool, destination: &str, transaction: &str, cursor: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE public.scarlett_trace_export_cursors
        SET xact_id = $2, cursor_id = $3, updated_at = clock_timestamp()
        WHERE destination = $1")
        .bind(destination).bind(transaction).bind(cursor).execute(pool).await?;
    Ok(())
}
