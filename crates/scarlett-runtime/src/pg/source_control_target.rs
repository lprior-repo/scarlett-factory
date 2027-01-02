use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlTarget {
    pub connection_id: Uuid,
    pub installation_id: Uuid,
    pub repository_id: Uuid,
    pub host: String,
    pub repository: String,
}

#[derive(sqlx::FromRow)]
struct Connection {
    connection_id: Uuid,
    installation_id: Uuid,
    repository_id: Uuid,
    external_installation: String,
}

const CONNECTIONS: &str = "SELECT c.id AS connection_id, i.id AS installation_id,
    r.id AS repository_id, i.external_id AS external_installation
    FROM projects p
    JOIN factory_project_source_control_connections c ON c.factory_project_id=p.id::text
    JOIN source_control_installations i ON i.id::text=c.installation_id
        AND i.org_id=p.org_id AND i.integration_id=c.integration_id
    JOIN factory_project_repositories pr ON pr.connection_id=c.id::text
    JOIN source_control_repositories r ON r.id::text=pr.repository_id AND r.installation_id=i.id::text
    WHERE p.org_id=$1 AND p.id::text=$2 AND c.integration_id=$3
      AND (($3='gitlab' AND lower(i.provider_metadata->>'host')=$4 AND r.external_id=$5)
        OR ($3='github' AND $4='github.com' AND lower(r.slug)=lower($5)))
      AND ($6::uuid IS NULL OR (c.id=$6 AND i.id=$7 AND r.id=$8))
    LIMIT 2 FOR SHARE OF c,i,pr,r";

async fn connections(
    tx: &mut PgConnection,
    scope: (&str, &str),
    provider: &str,
    host: &str,
    repository: &str,
    pin: Option<&SourceControlTarget>,
) -> sqlx::Result<Vec<Connection>> {
    sqlx::query_as(CONNECTIONS)
        .bind(scope.0).bind(scope.1).bind(provider).bind(host).bind(repository)
        .bind(pin.map(|p| p.connection_id)).bind(pin.map(|p| p.installation_id))
        .bind(pin.map(|p| p.repository_id)).fetch_all(tx).await
}

impl SourceControlTarget {
    pub async fn capture(
        tx: &mut PgConnection,
        scope: (&str, &str),
        provider: &str,
        host: &str,
        repository: &str,
    ) -> sqlx::Result<Option<Self>> {
        let rows = connections(tx, scope, provider, host, repository, None).await?;
        Ok(match rows.as_slice() {
            [row] => Some(Self {
                connection_id: row.connection_id,
                installation_id: row.installation_id,
                repository_id: row.repository_id,
                host: host.to_owned(),
                repository: repository.to_owned(),
            }),
            _ => None,
        })
    }

    pub async fn lock(
        &self,
        tx: &mut PgConnection,
        scope: (&str, &str),
        provider: &str,
    ) -> sqlx::Result<Option<String>> {
        let mut rows = connections(tx, scope, provider, &self.host, &self.repository, Some(self)).await?;
        Ok(if rows.len() == 1 { rows.pop().map(|row| row.external_installation) } else { None })
    }
}
