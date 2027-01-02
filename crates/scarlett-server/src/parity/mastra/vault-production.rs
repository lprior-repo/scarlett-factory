use std::sync::Arc;

use sqlx::PgPool;
use sqlx::types::Json;

use super::{
    NewVaultGrant, VaultCredentialRequest, VaultGrant, VaultPort, VaultPortError,
    crypto::{GrantAuthority, KEY_ID, VaultConfig, parse_field_values},
};

const GRANT_LOCK: &str = "mastra-vault-grant:";
const MAX_HOSTS: usize = 10;

pub struct PostgresVault {
    pool: PgPool,
    config: VaultConfig,
}

impl PostgresVault {
    pub fn from_launch_environment(pool: PgPool) -> Option<Self> {
        let config = VaultConfig::from_launch_environment()?;
        Some(Self { pool, config })
    }
}

impl VaultPort for PostgresVault {
    async fn open(&self, ticket: &str) -> Result<Option<VaultCredentialRequest>, VaultPortError> {
        Ok(self.config.keys.open_ticket(ticket))
    }

    async fn create_grant(&self, grant: NewVaultGrant) -> Result<VaultGrant, VaultPortError> {
        let secret = parse_field_values(
            &grant.values,
            grant.header.as_deref(),
            grant.format.as_deref(),
        )
        .map_err(VaultPortError::Invalid)?;
        let hosts = validate_grant_hosts(&grant.hosts)?;
        let raw = serde_json::to_string(&secret.values).map_err(|_| VaultPortError::Unavailable)?;
        let ciphertext = self
            .config
            .keys
            .seal(&raw, &grant.id)
            .map_err(|_| VaultPortError::Unavailable)?;
        let created_at = chrono::Utc::now();
        let created_at_text = created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(format!("{GRANT_LOCK}{}", grant.id))
            .execute(&mut *transaction)
            .await
            .map_err(|_| VaultPortError::Unavailable)?;
        let taken = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM mastra_vault_grants WHERE id = $1)",
        )
        .bind(&grant.id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| VaultPortError::Unavailable)?;
        if taken {
            return Err(VaultPortError::Rejected);
        }
        let authority = GrantAuthority {
            id: grant.id.clone(),
            org_id: grant.org_id.clone(),
            project_id: grant.project_id.clone(),
            environment_id: grant.environment_id.clone(),
            owner_kind: "user".to_owned(),
            owner_id: grant.user_id.clone(),
            label: grant.label.clone(),
            hosts: hosts.clone(),
            delegate_agent_id: grant.delegate_agent_id.clone(),
            credential: secret.credential_json(),
            secret_ciphertext: Some(ciphertext.clone()),
            created_at: created_at_text.clone(),
            revoked_at: None,
        };
        let mac = self
            .config
            .keys
            .sign_authority(&authority.to_json())
            .map_err(|_| VaultPortError::Unavailable)?;
        let inserted = sqlx::query(
            "INSERT INTO mastra_vault_grants (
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
        .bind(Json(&hosts))
        .bind(Json(secret.credential_json()))
        .bind(&grant.delegate_agent_id)
        .bind(&ciphertext)
        .bind(created_at)
        .bind(Option::<chrono::DateTime<chrono::Utc>>::None)
        .execute(&mut *transaction)
        .await
        .map_err(|_| VaultPortError::Unavailable)?;
        if inserted.rows_affected() == 0 {
            return Err(VaultPortError::Rejected);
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

    async fn answer(&self, request: &VaultCredentialRequest) -> Result<bool, VaultPortError> {
        let answered = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM mastra_vault_grants WHERE id = $1)",
        )
        .bind(&request.id)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| VaultPortError::Unavailable)?;
        Ok(answered)
    }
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
