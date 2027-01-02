use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};

use super::{
    NewVaultGrant, VaultCredentialRequest, VaultGrant, VaultPort, VaultPortError,
    crypto::{
        FieldSecret, GrantAuthority, KEY_ID, VaultConfig, host_covers, hosts_covered,
        parse_field_values,
    },
};

const GRANT_LOCK: &str = "agent-api-vault-grant:";
const MAX_HOSTS: usize = 10;
const MAX_ACTIVE_OWNER_GRANTS: usize = 1_024;
const GRANT_COLUMNS: &str = r#"id, "keyId" AS key_id, mac, "orgId" AS org_id,
    "projectId" AS project_id, "environmentId" AS environment_id,
    "ownerKind" AS owner_kind, "ownerId" AS owner_id, label, hosts, credential,
    "delegateAgentId" AS delegate_agent_id,
    "secretCiphertext" AS secret_ciphertext, "createdAt" AS created_at,
    "revokedAt" AS revoked_at"#;
const OWNER_SCOPE_SQL: &str = r#""orgId" = $1
    AND "projectId" IS NOT DISTINCT FROM $2
    AND "environmentId" IS NOT DISTINCT FROM $3
    AND "ownerKind" = 'user' AND "ownerId" = $4"#;

type VaultTransaction<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct StoredGrant {
    id: String,
    key_id: String,
    mac: String,
    org_id: String,
    project_id: Option<String>,
    environment_id: Option<String>,
    owner_kind: String,
    owner_id: String,
    label: String,
    hosts: Json<Vec<String>>,
    credential: Json<Value>,
    delegate_agent_id: Option<String>,
    secret_ciphertext: Option<String>,
    created_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

impl StoredGrant {
    fn authority(&self) -> GrantAuthority {
        GrantAuthority {
            id: self.id.clone(),
            org_id: self.org_id.clone(),
            project_id: self.project_id.clone(),
            environment_id: self.environment_id.clone(),
            owner_kind: self.owner_kind.clone(),
            owner_id: self.owner_id.clone(),
            label: self.label.clone(),
            hosts: self.hosts.0.clone(),
            delegate_agent_id: self.delegate_agent_id.clone(),
            credential: self.credential.0.clone(),
            secret_ciphertext: self.secret_ciphertext.clone(),
            created_at: format_timestamp(self.created_at),
            revoked_at: self.revoked_at.map(format_timestamp),
        }
    }

    fn credential_type(&self) -> Option<&str> {
        self.credential.0.get("type").and_then(Value::as_str)
    }
}

pub struct PostgresVault {
    pool: PgPool,
    config: VaultConfig,
}

impl PostgresVault {
    pub fn from_launch_environment(pool: PgPool) -> Option<Self> {
        let config = VaultConfig::from_launch_environment()?;
        Some(Self { pool, config })
    }

    async fn lock_owner(
        &self,
        grant: &NewVaultGrant,
        transaction: &mut VaultTransaction<'_>,
    ) -> Result<(), VaultPortError> {
        let identity = serde_json::to_string(&(
            &grant.org_id,
            &grant.project_id,
            &grant.environment_id,
            &grant.user_id,
            &grant.delegate_agent_id,
        ))
        .map_err(|_| VaultPortError::Unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(format!("{GRANT_LOCK}{identity}"))
            .execute(&mut **transaction)
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        Ok(())
    }

    async fn owner_grants(
        &self,
        grant: &NewVaultGrant,
        transaction: &mut VaultTransaction<'_>,
    ) -> Result<Vec<StoredGrant>, VaultPortError> {
        let sql = format!(
            "SELECT {GRANT_COLUMNS} FROM scarlett_vault_grants WHERE {OWNER_SCOPE_SQL} \
             AND \"revokedAt\" IS NULL LIMIT {}",
            MAX_ACTIVE_OWNER_GRANTS + 2
        );
        let rows = sqlx::query_as::<_, StoredGrant>(&sql)
            .bind(&grant.org_id)
            .bind(&grant.project_id)
            .bind(&grant.environment_id)
            .bind(&grant.user_id)
            .fetch_all(&mut **transaction)
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        if rows.len() > MAX_ACTIVE_OWNER_GRANTS + 1 {
            return Err(VaultPortError::Unavailable);
        }
        Ok(rows)
    }

    fn verify_rows(&self, rows: &[StoredGrant]) -> Result<(), VaultPortError> {
        let valid = rows.iter().all(|row| {
            self.config
                .keys
                .verify_authority(&row.authority().to_json(), &row.key_id, &row.mac)
        });
        if valid {
            Ok(())
        } else {
            Err(VaultPortError::Invalid("Invalid Vault grant".to_owned()))
        }
    }

    async fn insert_grant(
        &self,
        grant: &NewVaultGrant,
        authority: &GrantAuthority,
        created_at: DateTime<Utc>,
        transaction: &mut VaultTransaction<'_>,
    ) -> Result<(), VaultPortError> {
        let mac = self
            .config
            .keys
            .sign_authority(&authority.to_json())
            .map_err(|_| VaultPortError::Unavailable)?;
        let inserted = sqlx::query(
            "INSERT INTO scarlett_vault_grants (
                id, \"keyId\", mac, \"orgId\", \"projectId\", \"environmentId\",
                \"ownerKind\", \"ownerId\", label, hosts, credential,
                \"delegateAgentId\", \"secretCiphertext\", \"createdAt\", \"revokedAt\"
            ) VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15
            ) ON CONFLICT (id) DO NOTHING",
        )
        .bind(&grant.id)
        .bind(KEY_ID)
        .bind(&mac)
        .bind(&grant.org_id)
        .bind(&grant.project_id)
        .bind(&grant.environment_id)
        .bind("user")
        .bind(&grant.user_id)
        .bind(&grant.label)
        .bind(Json(&authority.hosts))
        .bind(Json(authority.credential.clone()))
        .bind(&grant.delegate_agent_id)
        .bind(&authority.secret_ciphertext)
        .bind(created_at)
        .bind(Option::<DateTime<Utc>>::None)
        .execute(&mut **transaction)
        .await
        .map_err(|_| VaultPortError::Unavailable)?;
        if inserted.rows_affected() == 0 {
            return Err(VaultPortError::Rejected);
        }
        Ok(())
    }

    async fn revoke_grant(
        &self,
        row: &StoredGrant,
        revoked_at: DateTime<Utc>,
        transaction: &mut VaultTransaction<'_>,
    ) -> Result<(), VaultPortError> {
        let mut authority = row.authority();
        authority.revoked_at = Some(format_timestamp(revoked_at));
        let mac = self
            .config
            .keys
            .sign_authority(&authority.to_json())
            .map_err(|_| VaultPortError::Unavailable)?;
        let updated = sqlx::query(
            "UPDATE scarlett_vault_grants
             SET \"revokedAt\" = $1, \"keyId\" = $2, mac = $3
             WHERE id = $4 AND \"orgId\" = $5
                AND \"projectId\" IS NOT DISTINCT FROM $6
                AND \"environmentId\" IS NOT DISTINCT FROM $7
                AND \"ownerKind\" = $8 AND \"ownerId\" = $9
                AND \"delegateAgentId\" IS NOT DISTINCT FROM $10
                AND mac = $11 AND \"revokedAt\" IS NULL",
        )
        .bind(revoked_at)
        .bind(KEY_ID)
        .bind(&mac)
        .bind(&row.id)
        .bind(&row.org_id)
        .bind(&row.project_id)
        .bind(&row.environment_id)
        .bind(&row.owner_kind)
        .bind(&row.owner_id)
        .bind(&row.delegate_agent_id)
        .bind(&row.mac)
        .execute(&mut **transaction)
        .await
        .map_err(|_| VaultPortError::Unavailable)?;
        if updated.rows_affected() == 1 {
            Ok(())
        } else {
            Err(VaultPortError::Rejected)
        }
    }

    async fn store_grant(&self, grant: NewVaultGrant) -> Result<VaultGrant, VaultPortError> {
        let secret = parse_field_values(
            &grant.values,
            grant.header.as_deref(),
            grant.format.as_deref(),
        )
        .map_err(VaultPortError::TypeError)?;
        let hosts = validate_grant_hosts(&grant.hosts)?;
        let raw = serde_json::to_string(&secret.values).map_err(|_| VaultPortError::Unavailable)?;
        let ciphertext = self
            .config
            .keys
            .seal(&raw, &grant.id)
            .map_err(|_| VaultPortError::Unavailable)?;
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        self.lock_owner(&grant, &mut transaction).await?;
        let taken = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM scarlett_vault_grants WHERE id = $1)",
        )
        .bind(&grant.id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| VaultPortError::Unavailable)?;
        if taken {
            return Err(VaultPortError::Rejected);
        }
        let active = self.owner_grants(&grant, &mut transaction).await?;
        if active.len() > MAX_ACTIVE_OWNER_GRANTS {
            return Err(VaultPortError::Unavailable);
        }
        self.verify_rows(&active)?;
        let existing = clashes(&hosts, &grant, &active);
        if let Some(taken) = existing.iter().find(|row| !replaceable(&hosts, row)) {
            return Err(clash_error(taken));
        }
        let created_at = truncate_to_millis(next_created_at(Utc::now(), &existing)?)?;
        let authority = grant_authority(&grant, &secret, &hosts, &ciphertext, created_at);
        self.insert_grant(&grant, &authority, created_at, &mut transaction)
            .await?;
        let live = self.owner_grants(&grant, &mut transaction).await?;
        self.verify_rows(&live)?;
        let live_count = live.len();
        let live = clashes(&hosts, &grant, &live);
        if live_count - live.len() > MAX_ACTIVE_OWNER_GRANTS {
            return Err(VaultPortError::Unavailable);
        }
        let raced = live
            .iter()
            .find(|row| !replaceable(&hosts, row) || outranks(row, created_at, &grant.id));
        if let Some(raced) = raced {
            return Err(clash_error(raced));
        }
        let revoked_at = truncate_to_millis(Utc::now())?;
        for row in &live {
            self.revoke_grant(row, revoked_at, &mut transaction).await?;
        }
        transaction
            .commit()
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        Ok(VaultGrant {
            id: grant.id,
            hosts,
        })
    }
}

impl VaultPort for PostgresVault {
    async fn open(&self, ticket: &str) -> Result<Option<VaultCredentialRequest>, VaultPortError> {
        Ok(self.config.keys.open_ticket(ticket))
    }

    async fn create_grant(&self, grant: NewVaultGrant) -> Result<VaultGrant, VaultPortError> {
        self.store_grant(grant).await
    }

    async fn answer(&self, request: &VaultCredentialRequest) -> Result<bool, VaultPortError> {
        let sql = format!(
            "SELECT {GRANT_COLUMNS} FROM scarlett_vault_grants WHERE {OWNER_SCOPE_SQL} AND id = $5"
        );
        let row = sqlx::query_as::<_, StoredGrant>(&sql)
            .bind(&request.org_id)
            .bind(&request.project_id)
            .bind(&request.environment_id)
            .bind(&request.user_id)
            .bind(&request.id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        let Some(row) = row else {
            return Ok(false);
        };
        self.verify_rows(std::slice::from_ref(&row))?;
        Ok(true)
    }
}

fn format_timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn truncate_to_millis(value: DateTime<Utc>) -> Result<DateTime<Utc>, VaultPortError> {
    DateTime::from_timestamp_millis(value.timestamp_millis()).ok_or(VaultPortError::Unavailable)
}

fn grant_authority(
    grant: &NewVaultGrant,
    secret: &FieldSecret,
    hosts: &[String],
    ciphertext: &str,
    created_at: DateTime<Utc>,
) -> GrantAuthority {
    GrantAuthority {
        id: grant.id.clone(),
        org_id: grant.org_id.clone(),
        project_id: grant.project_id.clone(),
        environment_id: grant.environment_id.clone(),
        owner_kind: "user".to_owned(),
        owner_id: grant.user_id.clone(),
        label: grant.label.clone(),
        hosts: hosts.to_vec(),
        delegate_agent_id: grant.delegate_agent_id.clone(),
        credential: secret.credential_json(),
        secret_ciphertext: Some(ciphertext.to_owned()),
        created_at: format_timestamp(created_at),
        revoked_at: None,
    }
}

fn hosts_overlap(left: &[String], right: &[String]) -> bool {
    left.iter().any(|left_host| {
        right.iter().any(|right_host| {
            host_covers(left_host, right_host) || host_covers(right_host, left_host)
        })
    })
}

fn clashes<'a>(
    hosts: &[String],
    grant: &NewVaultGrant,
    active: &'a [StoredGrant],
) -> Vec<&'a StoredGrant> {
    active
        .iter()
        .filter(|row| {
            row.id != grant.id
                && row.revoked_at.is_none()
                && row.delegate_agent_id == grant.delegate_agent_id
                && hosts_overlap(hosts, &row.hosts.0)
        })
        .collect()
}

fn replaceable(hosts: &[String], row: &StoredGrant) -> bool {
    row.credential_type() == Some("fields") && hosts_covered(hosts, &row.hosts.0)
}

fn outranks(row: &StoredGrant, created_at: DateTime<Utc>, id: &str) -> bool {
    row.created_at > created_at || (row.created_at == created_at && row.id.as_str() > id)
}

fn clash_error(row: &StoredGrant) -> VaultPortError {
    VaultPortError::Invalid(format!(
        "A Vault grant for these hosts already exists: {}",
        row.label
    ))
}

fn next_created_at(
    now: DateTime<Utc>,
    existing: &[&StoredGrant],
) -> Result<DateTime<Utc>, VaultPortError> {
    existing.iter().try_fold(now, |latest, row| {
        let candidate = row
            .created_at
            .checked_add_signed(Duration::milliseconds(1))
            .ok_or(VaultPortError::Unavailable)?;
        Ok(latest.max(candidate))
    })
}

fn validate_grant_hosts(hosts: &[String]) -> Result<Vec<String>, VaultPortError> {
    if hosts.is_empty() || hosts.len() > MAX_HOSTS {
        return Err(VaultPortError::Invalid(format!(
            "A Vault grant needs 1 to {MAX_HOSTS} hosts"
        )));
    }
    Ok(hosts.to_vec())
}

pub fn production_vault(pool: &PgPool) -> Option<Arc<PostgresVault>> {
    PostgresVault::from_launch_environment(pool.clone()).map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn stored(id: &str, label: &str, host_values: &[&str], kind: &str) -> StoredGrant {
        StoredGrant {
            id: id.to_owned(),
            key_id: KEY_ID.to_owned(),
            mac: String::new(),
            org_id: "o".to_owned(),
            project_id: None,
            environment_id: None,
            owner_kind: "user".to_owned(),
            owner_id: "u".to_owned(),
            label: label.to_owned(),
            hosts: Json(hosts(host_values)),
            credential: Json(serde_json::json!({"type": kind})),
            delegate_agent_id: None,
            secret_ciphertext: None,
            created_at: DateTime::UNIX_EPOCH,
            revoked_at: None,
        }
    }

    fn new_grant(id: &str, host_values: &[&str]) -> NewVaultGrant {
        NewVaultGrant {
            id: id.to_owned(),
            org_id: "o".to_owned(),
            project_id: None,
            environment_id: None,
            user_id: "u".to_owned(),
            delegate_agent_id: None,
            label: "new".to_owned(),
            hosts: hosts(host_values),
            values: super::super::VaultValues::new(Vec::new()),
            header: None,
            format: None,
        }
    }

    #[test]
    fn replacement_requires_fields_and_complete_host_coverage() {
        let old = stored("old", "Acme", &["api.acme.test"], "fields");
        assert!(replaceable(&hosts(&["*.acme.test"]), &old));
        let wild_old = stored("old", "Acme", &["*.acme.test"], "fields");
        assert!(!replaceable(&hosts(&["api.acme.test"]), &wild_old));
        let static_old = stored("old", "Acme", &["api.acme.test"], "static");
        assert!(!replaceable(&hosts(&["*.acme.test"]), &static_old));
    }

    #[test]
    fn clashes_match_overlap_and_delegate_but_not_the_same_id() {
        let grant = new_grant("new", &["api.acme.test"]);
        let same_host = stored("old", "Acme", &["api.acme.test"], "fields");
        let covered = stored("wild", "Acme", &["*.acme.test"], "fields");
        let other_host = stored("other", "Acme", &["cdn.other.test"], "fields");
        let active = vec![same_host, covered, other_host];
        let found = clashes(&grant.hosts, &grant, &active);
        assert_eq!(
            found.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            ["old", "wild"]
        );
        let same_id = new_grant("old", &["api.acme.test"]);
        assert!(clashes(&same_id.hosts, &same_id, &active[..1]).is_empty());
    }

    #[test]
    fn a_later_created_grant_outranks_an_earlier_one() {
        let created = DateTime::from_timestamp_millis(1_001).unwrap_or(DateTime::UNIX_EPOCH);
        let mut old = stored("old", "Acme", &["api.acme.test"], "fields");
        old.created_at = DateTime::from_timestamp_millis(1_000).unwrap_or(DateTime::UNIX_EPOCH);
        assert!(!outranks(&old, created, "new"));
        old.created_at = DateTime::from_timestamp_millis(2_000).unwrap_or(DateTime::UNIX_EPOCH);
        assert!(outranks(&old, created, "new"));
        old.created_at = created;
        assert!(outranks(&old, created, "aaa"));
        assert!(!outranks(&old, created, "zzz"));
    }
}
