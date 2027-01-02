use anyhow::Context as _;
use sqlx::Connection as _;

const FORBIDDEN_PORTS: [u16; 2] = [5432, 54341];
const OPT_IN: &str = "SCARLETT_TEST_DISPOSABLE_DB";
const ADMIN_URL: &str = "SCARLETT_PG_TEST_URL";

pub struct Database {
    admin: String,
    name: String,
    url: String,
}

impl Database {
    pub async fn create() -> anyhow::Result<Self> {
        anyhow::ensure!(
            std::env::var(OPT_IN).as_deref() == Ok("yes"),
            "set {OPT_IN}=yes to run against a disposable database"
        );
        let admin = std::env::var(ADMIN_URL)
            .with_context(|| format!("{ADMIN_URL} must name a disposable loopback PostgreSQL"))?;
        let parsed = url::Url::parse(&admin).context("database URL is invalid")?;
        let port = parsed.port().unwrap_or(5432);
        anyhow::ensure!(
            !FORBIDDEN_PORTS.contains(&port),
            "refusing to run against PostgreSQL port {port}"
        );
        anyhow::ensure!(
            matches!(
                parsed.host_str(),
                Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
            ),
            "refusing to run against a non-loopback database"
        );
        let name = format!("e2e_{}", uuid::Uuid::new_v4().simple());
        let mut next = parsed.clone();
        next.set_path(&name);
        let mut connection = sqlx::PgConnection::connect(&admin)
            .await
            .context("disposable database unreachable")?;
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&mut connection)
            .await
            .context("disposable database creation failed")?;
        Ok(Self {
            admin,
            name,
            url: next.to_string(),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub async fn connect(&self) -> anyhow::Result<sqlx::PgPool> {
        Ok(sqlx::PgPool::connect(&self.url).await?)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let admin = self.admin.clone();
        let statement = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        let _ = futures_executor::block_on(async move {
            let mut connection = sqlx::PgConnection::connect(&admin).await?;
            sqlx::query(&statement).execute(&mut connection).await?;
            anyhow::Ok(())
        });
    }
}
