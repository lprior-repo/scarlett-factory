//! Starts the real server as an ordinary database role: one that shares its name with the events
//! schema, and one whose database is rolled back to an earlier backup.

use std::error::Error;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::native_database::connect_options;
use sqlx::{Connection, PgConnection};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct Server {
    child: Child,
    port: u16,
    log: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn spawn(home: &Path, database_url: &str) -> TestResult<Self> {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let log = home.join("server.log");
        let output = File::create(&log)?;
        let child = Command::new(env!("CARGO_BIN_EXE_dev"))
            .current_dir(home)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or("PATH is not set")?)
            .env("HOME", home)
            .env("DATABASE_URL", database_url)
            .env(
                "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            )
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
            .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
            .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
            .env("PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?;
        Ok(Self { child, port, log })
    }

    fn log(&self) -> TestResult<String> {
        Ok(std::fs::read_to_string(&self.log)?)
    }

    fn get(&self, path: &str) -> std::io::Result<String> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            self.port
        )?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    }

    async fn ready(home: &Path, database_url: &str) -> TestResult<Self> {
        let mut server = Self::spawn(home, database_url)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            if let Some(status) = server.child.try_wait()? {
                return Err(format!("the server exited with {status}: {}", server.log()?).into());
            }
            if server
                .get("/ready")
                .is_ok_and(|response| response.starts_with("HTTP/1.1 200"))
            {
                return Ok(server);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("the server never became ready: {}", server.log()?).into())
    }

    async fn exited(&mut self) -> TestResult<ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("the server kept running: {}", self.log()?).into())
    }
}

async fn tables(admin: &mut PgConnection, schema: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = $1 ORDER BY tablename",
    )
    .bind(schema)
    .fetch_all(admin)
    .await
}

const EVENT_TABLES: [&str; 7] = [
    "event",
    "kickoff_completion",
    "kickoff_completion_telemetry",
    "kickoff_telemetry_drain",
    "workflow_blob",
    "workflow_event",
    "workflow_run",
];

#[tokio::test]
async fn a_role_named_scarlett_keeps_reading_the_public_tables() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut admin = PgConnection::connect(&db.url()).await?;
    for statement in [
        "CREATE ROLE scarlett LOGIN",
        "CREATE DATABASE app OWNER scarlett",
    ] {
        sqlx::query(statement).execute(&mut admin).await?;
    }
    let url = |role: &str| {
        format!(
            "postgres://{role}@127.0.0.1:{}/app?sslmode=disable",
            db.port()
        )
    };
    let home = tempfile::tempdir()?;
    let mut admin = PgConnection::connect(&url("factory")).await?;

    drop(Server::ready(home.path(), &url("scarlett")).await?);
    sqlx::query(
        "INSERT INTO public.scarlett_datasets (id, name, version, \"createdAt\", \"updatedAt\")
         VALUES ('kept', 'Kept dataset', 1, now(), now())",
    )
    .execute(&mut admin)
    .await?;
    let public = tables(&mut admin, "public").await?;

    let second = Server::ready(home.path(), &url("scarlett")).await?;
    let datasets = second.get("/api/datasets")?;
    assert!(datasets.contains("Kept dataset"), "{datasets}");
    drop(second);
    assert_eq!(tables(&mut admin, "scarlett").await?, EVENT_TABLES);
    assert_eq!(tables(&mut admin, "public").await?, public);

    // What the second start used to leave behind: empty copies, and one that startup fills.
    for table in &public {
        sqlx::query(&format!(
            "CREATE TABLE scarlett.\"{table}\" (LIKE public.\"{table}\" INCLUDING ALL)"
        ))
        .execute(&mut admin)
        .await?;
    }
    sqlx::raw_sql(
        "INSERT INTO scarlett.intake_data_migrations SELECT * FROM public.intake_data_migrations;
         GRANT ALL ON ALL TABLES IN SCHEMA scarlett TO scarlett",
    )
    .execute(&mut admin)
    .await?;
    let damaged = tables(&mut admin, "scarlett").await?;
    let third = Server::ready(home.path(), &url("scarlett")).await?;
    let datasets = third.get("/api/datasets")?;
    assert!(datasets.contains("Kept dataset"), "{datasets}");
    drop(third);
    assert_eq!(tables(&mut admin, "scarlett").await?, damaged);

    // Work written to a copy must not go missing silently.
    sqlx::query(
        "INSERT INTO scarlett.scarlett_datasets (id, name, version, \"createdAt\", \"updatedAt\")
         VALUES ('stranded', 'Stranded dataset', 1, now(), now())",
    )
    .execute(&mut admin)
    .await?;
    let mut refused = Server::spawn(home.path(), &url("scarlett"))?;
    assert!(!refused.exited().await?.success());
    let log = refused.log()?;
    assert!(
        log.contains("are in schema scarlett: scarlett.scarlett_datasets."),
        "{log}"
    );
    let stranded: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett.scarlett_datasets")
        .fetch_one(&mut admin)
        .await?;
    assert_eq!(stranded, 1);

    // The other programs share these options. A search_path in the URL must not win either.
    for url in [
        url("scarlett"),
        format!("{}&options=-c%20search_path%3Dscarlett", url("scarlett")),
    ] {
        let mut connection = PgConnection::connect_with(&connect_options(&url)?).await?;
        let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(&mut connection)
            .await?;
        assert_eq!(schema, "public");
        connection.close().await?;
        let flow = scarlett_runtime::flow::store::connect(&url).await?;
        let settings: (String, String) = sqlx::query_as(
            "SELECT current_schema()::text, current_setting('default_transaction_read_only')",
        )
        .fetch_one(&flow)
        .await?;
        assert_eq!(settings, ("public".to_owned(), "on".to_owned()));
        flow.close().await;
    }
    admin.close().await?;
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_backup_rolls_back_the_servers_own_database_in_place() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut admin = PgConnection::connect(&db.url()).await?;
    for statement in [
        "CREATE ROLE operator LOGIN",
        "CREATE DATABASE app OWNER operator",
    ] {
        sqlx::query(statement).execute(&mut admin).await?;
    }
    let url = |role: &str| {
        format!(
            "postgres://{role}@127.0.0.1:{}/app?sslmode=disable",
            db.port()
        )
    };
    let mut admin = PgConnection::connect(&url("factory")).await?;
    sqlx::query("CREATE EXTENSION vector SCHEMA public")
        .execute(&mut admin)
        .await?;
    admin.close().await?;
    let home = tempfile::tempdir()?;
    drop(Server::ready(home.path(), &url("operator")).await?);

    let mut owner = PgConnection::connect(&url("operator")).await?;
    let superuser: String = sqlx::query_scalar("SHOW is_superuser")
        .fetch_one(&mut owner)
        .await?;
    assert_eq!(superuser, "off");
    let identities: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns
         WHERE table_schema = 'public' AND is_identity = 'YES'",
    )
    .fetch_one(&mut owner)
    .await?;
    assert!(identities > 1, "the server created no identity columns");
    sqlx::raw_sql(
        "INSERT INTO public.scarlett_datasets (id, name, version, \"createdAt\", \"updatedAt\")
             VALUES ('kept', 'Kept dataset', 1, now(), now());
         CREATE TABLE recall (id text PRIMARY KEY, embedding vector(3));
         INSERT INTO recall VALUES ('a', '[1,2,3]')",
    )
    .execute(&mut owner)
    .await?;
    let public = tables(&mut owner, "public").await?;
    owner.close().await?;

    let run = |script: &str, arguments: &[&std::ffi::OsStr]| -> TestResult<String> {
        let output = Command::new(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../scripts")
                .join(script),
        )
        .env("DATABASE_URL", url("operator"))
        .args(arguments)
        .output()?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if output.status.success() {
            Ok(text)
        } else {
            Err(text.into())
        }
    };
    let backups = home.path().join("backups");
    run("backup-native.sh", &[backups.as_os_str()])?;
    let dump = std::fs::read_dir(&backups)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "dump")
        })
        .ok_or("no dump was written")?;

    let mut owner = PgConnection::connect(&url("operator")).await?;
    sqlx::raw_sql(
        "UPDATE scarlett_datasets SET name = 'Damaged dataset';
         DELETE FROM recall; CREATE TABLE later (id bigserial, other bigint GENERATED ALWAYS AS IDENTITY)",
    )
    .execute(&mut owner)
    .await?;
    owner.close().await?;
    run(
        "restore-native.sh",
        &["--replace-existing-data".as_ref(), dump.as_os_str()],
    )?;

    let mut owner = PgConnection::connect(&url("operator")).await?;
    assert_eq!(tables(&mut owner, "public").await?, public);
    assert_eq!(tables(&mut owner, "scarlett").await?, EVENT_TABLES);
    let recalled: Vec<String> = sqlx::query_scalar("SELECT id FROM recall")
        .fetch_all(&mut owner)
        .await?;
    assert_eq!(recalled, ["a"]);
    owner.close().await?;
    let server = Server::ready(home.path(), &url("operator")).await?;
    let datasets = server.get("/api/datasets")?;
    assert!(datasets.contains("Kept dataset"), "{datasets}");
    drop(server);
    db.stop().await?;
    Ok(())
}
