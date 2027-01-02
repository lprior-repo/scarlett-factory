use std::collections::BTreeMap;

use scarlett_flow::engine::Outcome;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api_vault::{VaultScope, VaultStore, run_secrets::{RunSecrets, SecretError, SecretMasker}};
use crate::flow::steps::{failure, remote};

fn declarations(config: &Value) -> Result<Vec<(&str, &str)>, Outcome> {
    let mut names = Vec::new();
    if let Some(value) = config.get("secrets") {
    match value {
        Value::Array(items) if items.len() <= remote::MAX_ENVIRONMENT_VARIABLES => {
            for item in items {
                let name = item.as_str().ok_or_else(|| failure("process_config"))?;
                names.push((name, name));
            }
        }
        Value::Object(items) if items.len() <= remote::MAX_ENVIRONMENT_VARIABLES => {
            for (variable, name) in items {
                names.push((variable.as_str(), name.as_str().ok_or_else(|| failure("process_config"))?));
            }
        }
        _ => return Err(failure("process_config")),
    }
    }
    if let Some(env) = config.get("env") {
        let env = env.as_object().ok_or_else(|| failure("process_config"))?;
        if env.len() > remote::MAX_ENVIRONMENT_VARIABLES { return Err(failure("process_config")); }
        for (variable, value) in env {
            if let Some(object) = value.as_object() {
                if object.len() != 1 { return Err(failure("process_config")); }
                let name = object.get("$secret").and_then(Value::as_str).ok_or_else(|| failure("process_config"))?;
                names.push((variable.as_str(), name));
            }
        }
    }
    if names.len() > remote::MAX_ENVIRONMENT_VARIABLES { return Err(failure("process_config")); }
    if names.iter().any(|(variable, name)| variable.is_empty() || variable.len() > 255 || name.is_empty() || name.len() > 255 || name.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '_'))) {
        return Err(failure("process_config"));
    }
    Ok(names)
}

fn missing(name: &str) -> Outcome {
    let mut outcome = failure("missing_secret");
    outcome.message = Some(format!("no secret named `{name}`"));
    outcome
}

pub(super) async fn for_run(pool: &PgPool, run: Uuid, config: &Value) -> Result<Option<RunSecrets>, Outcome> {
    let names = declarations(config)?;
    if names.is_empty() { return Ok(None); }
    let Some(key) = std::env::var_os("FACTORY_CREDENTIAL_ENCRYPTION_KEY") else {
        return Err(missing(names[0].1));
    };
    let Some(key) = key.to_str() else { return Err(failure("secret_store")); };
    let scope: Option<(String, String)> = sqlx::query_as("SELECT org, project_id FROM public.scarlett_api_runs WHERE run_id = $1")
        .bind(run).fetch_optional(pool).await.map_err(|_| failure("secret_store"))?;
    let (org, project) = scope.ok_or_else(|| failure("secret_store"))?;
    let scope = VaultScope::new(org, project).map_err(|_| failure("secret_store"))?;
    let store = VaultStore::from_config_key(pool.clone(), key).map_err(|_| failure("secret_store"))?;
    Ok(Some(RunSecrets::new(store, scope)))
}

pub(in crate::flow::steps) async fn resolve(config: &Value, environment: &mut BTreeMap<String, String>, secrets: Option<&RunSecrets>) -> Result<Option<SecretMasker>, Outcome> {
    let names = declarations(config)?;
    for (variable, name) in names {
        let Some(secrets) = secrets else { return Err(missing(name)); };
        let value = match secrets.resolve(name).await {
            Ok(value) => value,
            Err(SecretError::Unknown(_)) => return Err(missing(name)),
            Err(_) => return Err(failure("secret_store")),
        };
        environment.insert(variable.to_owned(), value);
    }
    remote::environment(config, environment).map_err(failure)?;
    Ok(secrets.map(RunSecrets::masker))
}

pub(in crate::flow::steps) fn mask(mut outcome: Outcome, masker: Option<&SecretMasker>) -> Outcome {
    let Some(masker) = masker else { return outcome; };
    let Some(object) = std::rc::Rc::make_mut(&mut outcome.output).as_object_mut() else {
        return failure("secret_masking");
    };
    for name in ["stdout", "stderr"] {
        if let Some(Value::String(text)) = object.get_mut(name) {
            match masker.mask(text) {
                Ok(masked) => *text = masked,
                Err(_) => return failure("secret_masking"),
            }
        }
    }
    outcome
}
