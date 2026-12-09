use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::units::{
    ProjectReads, factory_session_model_policy as model_context,
    factory_session_reads::guarded_session_resource_with_live,
};

const LOCAL: &str = "local";

pub const CONTROLLER: &str = "code";

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Transfer {
        thread: String,
        from: String,
        to: String,
    },
    Unchanged {
        thread: String,
        owner: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("An authenticated user is required to transfer thread ownership")]
    Unauthenticated,
    #[error("agent controller \"{0}\" not found")]
    ControllerNotFound(String),
    #[error("Thread not found")]
    ThreadNotFound,
    #[error(transparent)]
    Policy(#[from] model_context::PolicyDenial),
    #[error("error transferring controller thread ownership")]
    Storage,
}

impl PartialEq for Refusal {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Policy(left), Self::Policy(right)) => left.to_string() == right.to_string(),
            (Self::ControllerNotFound(left), Self::ControllerNotFound(right)) => left == right,
            (Self::Unauthenticated, Self::Unauthenticated)
            | (Self::ThreadNotFound, Self::ThreadNotFound)
            | (Self::Storage, Self::Storage) => true,
            _ => false,
        }
    }
}

impl Eq for Refusal {}

impl From<sqlx::Error> for Refusal {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

impl Refusal {
    pub fn status(&self) -> u16 {
        match self {
            Self::Storage | Self::Policy(_) => 500,
            Self::Unauthenticated => 401,
            Self::ControllerNotFound(_) | Self::ThreadNotFound => 404,
        }
    }

    pub fn body(&self) -> Value {
        json!({ "error": self.to_string() })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope<'a> {
    pub owner: &'a str,
    pub resource: &'a str,
    pub host_owner: &'a str,
}

pub fn recognize(controller: &str) -> Result<(), Refusal> {
    if controller == CONTROLLER {
        Ok(())
    } else {
        Err(Refusal::ControllerNotFound(controller.to_owned()))
    }
}

pub async fn transfer(
    pool: &sqlx::PgPool,
    storage: &ProjectReads,
    session: &str,
    thread: &str,
    live_resource: Option<&str>,
) -> Result<Effect, Refusal> {
    let integrations = integrations(storage);
    let resource = guarded_session_resource_with_live(pool, session, integrations, live_resource)
        .await?
        .ok_or(Refusal::ThreadNotFound)?;
    let scope = Scope {
        owner: LOCAL,
        resource: &resource,
        host_owner: CONTROLLER,
    };
    model_context::check_authority(
        pool,
        LOCAL,
        model_context::Address {
            session,
            resource: &resource,
            thread,
        },
        integrations,
    )
    .await??;
    let mut connection = pool.acquire().await?;
    let effect = plan(&mut connection, thread, &scope).await?;
    commit(&mut connection, &scope, &effect).await?;
    Ok(effect)
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"]
    } else {
        &["github"]
    }
}

pub async fn plan(
    connection: &mut PgConnection,
    thread: &str,
    scope: &Scope<'_>,
) -> Result<Effect, Refusal> {
    if scope.owner.is_empty() {
        return Err(Refusal::Unauthenticated);
    }
    let metadata = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT metadata FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread)
    .bind(scope.resource)
    .fetch_optional(&mut *connection)
    .await?
    .flatten();
    let Some(metadata) = metadata else {
        return Err(Refusal::ThreadNotFound);
    };
    let current = stored_owner(Some(&metadata)).unwrap_or(scope.host_owner);
    if current == scope.owner {
        Ok(Effect::Unchanged {
            thread: thread.to_owned(),
            owner: current.to_owned(),
        })
    } else {
        Ok(Effect::Transfer {
            thread: thread.to_owned(),
            from: current.to_owned(),
            to: scope.owner.to_owned(),
        })
    }
}

pub async fn commit(
    connection: &mut PgConnection,
    scope: &Scope<'_>,
    effect: &Effect,
) -> Result<(), Refusal> {
    let Effect::Transfer { thread, .. } = effect else {
        return Ok(());
    };
    let written = sqlx::query_scalar::<_, Option<Value>>(
        r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        UPDATE mastra_threads SET
            metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object('ownerId', $3::text),
            "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
        FROM stamp
        WHERE id = $1 AND "resourceId" = $2
          AND COALESCE(metadata->>'ownerId', $4::text) IS DISTINCT FROM $3::text
        RETURNING metadata"#,
    )
    .bind(thread)
    .bind(scope.resource)
    .bind(scope.owner)
    .bind(scope.host_owner)
    .fetch_optional(&mut *connection)
    .await?;
    match written {
        Some(_) => Ok(()),
        None => {
            let exists = sqlx::query_scalar::<_, bool>(
                r#"SELECT EXISTS (SELECT 1 FROM mastra_threads
                    WHERE id = $1 AND "resourceId" = $2)"#,
            )
            .bind(thread)
            .bind(scope.resource)
            .fetch_one(&mut *connection)
            .await?;
            if exists {
                Ok(())
            } else {
                Err(Refusal::ThreadNotFound)
            }
        }
    }
}

fn stored_owner(metadata: Option<&Value>) -> Option<&str> {
    metadata
        .and_then(|value| value.get("ownerId"))
        .and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    const ORIGINAL: &str = include_str!("factory-controller-thread-owner-original.json");
    const DATABASE: &str = "postgres://factory@127.0.0.1:54339/scarlett_rust_parity";
    const HOST: &str = "mastra-code";
    const USER: &str = "local";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn original() -> Result<Value, serde_json::Error> {
        serde_json::from_str(ORIGINAL)
    }

    fn captured<'a>(
        original: &'a Value,
        name: &str,
    ) -> Result<&'a Value, Box<dyn std::error::Error>> {
        original["requests"]
            .as_array()
            .and_then(|requests| requests.iter().find(|request| request["name"] == name))
            .ok_or_else(|| format!("captured request {name} missing").into())
    }

    fn thread<'a>(original: &'a Value, id: &str) -> Result<&'a Value, Box<dyn std::error::Error>> {
        original["threads"]
            .as_array()
            .and_then(|threads| threads.iter().find(|thread| thread["id"] == id))
            .ok_or_else(|| format!("captured thread {id} missing").into())
    }

    fn scope<'a>(owner: &'a str, resource: &'a str) -> Scope<'a> {
        Scope {
            owner,
            resource,
            host_owner: HOST,
        }
    }

    async fn insert(
        connection: &mut PgConnection,
        id: &str,
        resource: &str,
        metadata: &Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO mastra_threads
                (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
            VALUES ($1, $2, 'Synthetic', $3, now() - interval '1 hour', now() - interval '1 hour',
                now() - interval '1 hour', now() - interval '1 hour')"#,
        )
        .bind(id)
        .bind(resource)
        .bind(sqlx::types::Json(metadata))
        .execute(&mut *connection)
        .await?;
        Ok(())
    }

    async fn stored_row(
        connection: &mut PgConnection,
        id: &str,
    ) -> Result<(Value, bool), sqlx::Error> {
        let row = sqlx::query_as::<_, (Option<Value>, bool)>(
            r#"SELECT metadata, "updatedAtZ" > now() - interval '1 minute'
            FROM mastra_threads WHERE id = $1"#,
        )
        .bind(id)
        .fetch_optional(&mut *connection)
        .await?;
        Ok(row
            .map(|(metadata, touched)| (metadata.unwrap_or(Value::Null), touched))
            .unwrap_or((Value::Null, false)))
    }

    async fn transfer(
        connection: &mut PgConnection,
        thread: &str,
        resource: &str,
    ) -> Result<Effect, Refusal> {
        let scope = scope(USER, resource);
        let effect = plan(connection, thread, &scope).await?;
        commit(connection, &scope, &effect).await?;
        Ok(effect)
    }

    #[test]
    fn stored_owner_reads_only_strings() {
        assert_eq!(stored_owner(None), None);
        assert_eq!(stored_owner(Some(&json!({}))), None);
        assert_eq!(stored_owner(Some(&json!({"ownerId":""}))), Some(""));
        assert_eq!(stored_owner(Some(&json!({"ownerId":7}))), None);
        assert_eq!(
            stored_owner(Some(&json!({"ownerId":"local"}))),
            Some("local")
        );
    }

    #[test]
    fn refusals_match_the_captured_original_responses() -> TestResult {
        let original = original()?;
        for (name, refusal) in [
            (
                "transfer_unknown_controller",
                Refusal::ControllerNotFound("unknown".to_owned()),
            ),
            ("transfer_unknown_thread", Refusal::ThreadNotFound),
            ("transfer_foreign_thread", Refusal::ThreadNotFound),
            (
                "transfer_live_session_unrelated_thread",
                Refusal::ThreadNotFound,
            ),
            (
                "transfer_thread_of_unstarted_session",
                Refusal::Policy(model_context::PolicyDenial::OwnershipUnavailable),
            ),
        ] {
            let captured = captured(&original, name)?;
            let status = captured["status"]
                .as_u64()
                .and_then(|status| u16::try_from(status).ok())
                .ok_or("captured status missing")?;
            assert_eq!(refusal.status(), status);
            assert_eq!(refusal.body(), captured["body"]);
        }
        assert_eq!(
            recognize("unknown"),
            Err(Refusal::ControllerNotFound("unknown".to_owned()))
        );
        assert_eq!(recognize(CONTROLLER), Ok(()));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the disposable Factory controller replay"]
    async fn commit_writes_the_rows_the_original_wrote() -> TestResult {
        assert_eq!(
            std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        assert_eq!(std::env::var("DATABASE_URL").as_deref(), Ok(DATABASE));
        let original = original()?;
        let untransferred = thread(&original, "owner-glm-switch-first")?["metadata"].clone();
        let transferred = thread(&original, "owner-glm-first")?["metadata"].clone();
        let ownerless = thread(&original, "owner-glm-ownerless")?["metadata"].clone();
        let foreign = thread(&original, "owner-glm-foreign")?["metadata"].clone();
        let transferred_owner =
            captured(&original, "transfer_active_thread")?["body"]["ownerId"].clone();
        let ownerless_owner =
            captured(&original, "transfer_ownerless_thread")?["body"]["ownerId"].clone();
        let repeat = captured(&original, "transfer_repeat_same_owner")?["body"].clone();
        let captured_touched = |id: &str| -> Result<bool, Box<dyn std::error::Error>> {
            let touched = thread(&original, id)?["updatedAtTouched"]
                .as_bool()
                .ok_or("captured updatedAtTouched missing")?;
            Ok(touched)
        };
        let first_touched = captured_touched("owner-glm-first")?;
        let foreign_touched = captured_touched("owner-glm-foreign")?;
        let ownerless_touched = captured_touched("owner-glm-ownerless")?;

        let mut connection = PgConnection::connect(DATABASE).await?;
        sqlx::query("TRUNCATE mastra_threads")
            .execute(&mut connection)
            .await?;
        insert(&mut connection, "owner-glm-first", "local", &untransferred).await?;
        insert(
            &mut connection,
            "owner-glm-ownerless",
            "local",
            &json!({"customTag": "kept"}),
        )
        .await?;
        insert(
            &mut connection,
            "owner-glm-foreign",
            "owner-glm-foreign-resource",
            &foreign,
        )
        .await?;

        let effect = transfer(&mut connection, "owner-glm-first", "local").await?;
        assert_eq!(
            effect,
            Effect::Transfer {
                thread: "owner-glm-first".to_owned(),
                from: HOST.to_owned(),
                to: USER.to_owned()
            }
        );
        let (metadata, touched) = stored_row(&mut connection, "owner-glm-first").await?;
        assert_eq!(metadata, transferred);
        assert_eq!(metadata["ownerId"], transferred_owner);
        assert_eq!(touched, first_touched);

        let effect = transfer(&mut connection, "owner-glm-first", "local").await?;
        assert_eq!(
            effect,
            Effect::Unchanged {
                thread: "owner-glm-first".to_owned(),
                owner: USER.to_owned()
            }
        );
        assert_eq!(repeat, json!({"ok": true, "ownerId": USER}));

        assert_eq!(
            transfer(&mut connection, "owner-glm-missing", "local").await,
            Err(Refusal::ThreadNotFound)
        );
        assert_eq!(
            transfer(&mut connection, "owner-glm-foreign", "local").await,
            Err(Refusal::ThreadNotFound)
        );
        let (metadata, touched) = stored_row(&mut connection, "owner-glm-foreign").await?;
        assert_eq!(metadata, foreign);
        assert_eq!(touched, foreign_touched);

        let effect = transfer(&mut connection, "owner-glm-ownerless", "local").await?;
        assert_eq!(
            effect,
            Effect::Transfer {
                thread: "owner-glm-ownerless".to_owned(),
                from: HOST.to_owned(),
                to: USER.to_owned()
            }
        );
        let (metadata, touched) = stored_row(&mut connection, "owner-glm-ownerless").await?;
        assert_eq!(metadata, ownerless);
        assert_eq!(metadata["ownerId"], ownerless_owner);
        assert_eq!(touched, ownerless_touched);

        assert_eq!(
            plan(&mut connection, "owner-glm-first", &scope("", "local")).await,
            Err(Refusal::Unauthenticated)
        );
        assert_eq!(
            transfer(
                &mut connection,
                "owner-glm-first",
                "owner-glm-foreign-resource"
            )
            .await,
            Err(Refusal::ThreadNotFound)
        );
        let (metadata, _) = stored_row(&mut connection, "owner-glm-first").await?;
        assert_eq!(metadata, transferred);

        let mut moved = transferred.clone();
        moved["ownerId"] = json!("someone-else");
        let moved_scope = scope("someone-else", "local");
        let moved_effect = Effect::Transfer {
            thread: "owner-glm-first".to_owned(),
            from: HOST.to_owned(),
            to: "someone-else".to_owned(),
        };
        commit(&mut connection, &moved_scope, &moved_effect).await?;
        let (metadata, _) = stored_row(&mut connection, "owner-glm-first").await?;
        assert_eq!(metadata, moved);
        commit(&mut connection, &moved_scope, &moved_effect).await?;
        let (metadata, _) = stored_row(&mut connection, "owner-glm-first").await?;
        assert_eq!(metadata, moved);
        assert_eq!(
            transfer(&mut connection, "owner-glm-first", "local").await?,
            Effect::Transfer {
                thread: "owner-glm-first".to_owned(),
                from: "someone-else".to_owned(),
                to: USER.to_owned()
            }
        );
        let (metadata, _) = stored_row(&mut connection, "owner-glm-first").await?;
        assert_eq!(metadata, transferred);

        sqlx::query("DELETE FROM mastra_threads WHERE id LIKE 'owner-glm-%'")
            .execute(&mut connection)
            .await?;
        Ok(())
    }
}
