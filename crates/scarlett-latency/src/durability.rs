use sqlx::PgPool;

use crate::error::{BenchError, Result};

pub const REQUIRED: [(&str, &str); 3] = [
    ("fsync", "on"),
    ("synchronous_commit", "on"),
    ("full_page_writes", "on"),
];

pub async fn require(pool: &PgPool) -> Result<()> {
    for (name, required) in REQUIRED {
        let found: String = sqlx::query_scalar("SELECT current_setting($1)")
            .bind(name)
            .fetch_one(pool)
            .await?;
        check(name, required, &found)?;
    }
    Ok(())
}

fn check(name: &str, required: &str, found: &str) -> Result<()> {
    if found == required {
        return Ok(());
    }
    Err(BenchError::Prerequisite(format!(
        "PostgreSQL has {name}={found}; this benchmark only runs with {name}={required}"
    )))
}

#[cfg(test)]
mod tests {
    use super::{REQUIRED, check, require};
    use crate::durable::connect;
    use crate::error::{BenchError, Result};

    #[test]
    fn weaker_settings_are_refused_by_name() {
        for (name, required) in REQUIRED {
            assert!(check(name, required, "on").is_ok());
            let refused = check(name, required, "off").map_err(|error| error.to_string());
            assert!(refused.is_err_and(|text| text.contains(&format!("{name}=off"))));
        }
        assert!(check("synchronous_commit", "on", "local").is_err());
    }

    #[tokio::test]
    #[ignore = "needs DATABASE_URL naming a disposable PostgreSQL started with fsync=off"]
    async fn a_live_server_without_fsync_is_refused() -> Result<()> {
        let url = std::env::var("DATABASE_URL")
            .map_err(|_| BenchError::Usage(String::from("DATABASE_URL is not set")))?;
        let pool = connect(&url).await?;
        let refused = require(&pool).await.map_err(|error| error.to_string());
        assert!(refused.is_err_and(|text| text.contains("fsync=off")));
        Ok(())
    }
}
