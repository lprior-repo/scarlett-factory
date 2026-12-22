use std::env;

use crate::util::{
    db_name, ensure_disposable_db, ensure_loopback_only, env_u16, parity_root, run_psql_file,
    run_psql_sql,
};

pub const PROJECT_DELETE_LINKED_ID: &str = "a1000000-0000-4000-8000-0000000000d2";

pub fn project_delete_late_failure_sql() -> String {
    format!(
        "CREATE OR REPLACE FUNCTION scarlett_delete_replay_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.id = '{PROJECT_DELETE_LINKED_ID}' THEN RAISE EXCEPTION 'Scarlett replay rejected project deletion'; END IF; RETURN OLD; END; $$; CREATE TRIGGER scarlett_delete_replay BEFORE DELETE ON factory_projects FOR EACH ROW EXECUTE FUNCTION scarlett_delete_replay_failure();"
    )
}

pub const PROJECT_PATCH_TRIGGER_SQL: &str = "CREATE TABLE IF NOT EXISTS parity_project_update_log (project_id uuid NOT NULL, stamped boolean NOT NULL); CREATE OR REPLACE FUNCTION parity_count_project_update() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE touches bigint; BEGIN INSERT INTO parity_project_update_log VALUES (NEW.id, NEW.updated_at >= statement_timestamp() - interval '10 seconds' AND NEW.updated_at <= statement_timestamp() + interval '1 second'); SELECT count(*) INTO touches FROM parity_project_update_log WHERE project_id = NEW.id; NEW.updated_at := TIMESTAMPTZ '2026-02-01 00:00:00+00' + touches * interval '1 millisecond'; RETURN NEW; END $$; CREATE OR REPLACE TRIGGER parity_count_project_update BEFORE UPDATE ON factory_projects FOR EACH ROW EXECUTE FUNCTION parity_count_project_update(); TRUNCATE parity_project_update_log;";

pub const PROJECT_PATCH_DUMP_SQL: &str = "SELECT jsonb_build_object('projects', (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id) FROM factory_projects p WHERE p.id::text LIKE 'a1000000-0000-4000-8000-00000000000%'), 'writes', (SELECT COALESCE(jsonb_agg(jsonb_build_array(project_id, writes, stamped) ORDER BY project_id), '[]') FROM (SELECT project_id, count(*) AS writes, bool_and(stamped) AS stamped FROM parity_project_update_log GROUP BY project_id) AS counts));";

pub const PROVIDER_CHECK_RESET_SQL: &str = "BEGIN; DELETE FROM custom_providers WHERE provider_id LIKE 'provider-check-%'; DELETE FROM user_custom_providers WHERE provider_id LIKE 'provider-check-%'; INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at) VALUES ('e4000000-0000-4000-8000-000000000001', 'local', 'oracle', 'provider-check-org-row', 'Provider Check Org', 'http://127.0.0.1:43932/success', '[\"org-model\"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'); INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, created_at, updated_at) VALUES ('e4000000-0000-4000-8000-000000000002', 'local', 'local', 'oracle', 'provider-check-cas-row', 'Provider Check User', 'http://127.0.0.1:43932/cas', '[\"user-model\"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'), ('e4000000-0000-4000-8000-000000000003', 'local', 'peer', 'oracle', 'provider-check-missing-user-row', 'Provider Check Peer', 'http://127.0.0.1:43932/success', '[\"peer-model\"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'); COMMIT;";

pub const PROVIDER_CHECK_DUMP_SQL: &str = "SELECT jsonb_agg(jsonb_build_object('org', org_id, 'user', user_id, 'provider', provider_id, 'url', url, 'models', models, 'check', last_check::jsonb - 'at', 'dated', last_check::jsonb ->> 'at' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z$', 'keySealed', api_key LIKE 'scarlett:factory-secret:v1:%', 'headersSealed', headers LIKE 'scarlett:factory-secret:v1:%', 'edited', updated_at > created_at) ORDER BY org_id, user_id, provider_id) FROM (SELECT org_id, NULL::text AS user_id, provider_id, url, models, api_key, headers, last_check, created_at, updated_at FROM custom_providers UNION ALL SELECT org_id, user_id, provider_id, url, models, api_key, headers, last_check, created_at, updated_at FROM user_custom_providers) AS providers WHERE provider_id LIKE 'provider-check-%';";

pub const PROVIDER_REMOVAL_RESET_SQL: &str = "BEGIN; INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at) SELECT ('e2000000-0000-4000-8000-00000000000' || seed)::uuid, org, 'local', provider, name, 'https://fixture.example.invalid/v1', json_build_array(model), '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00' FROM (VALUES ('1', 'local', 'remove-oracle-shared', 'Removal Shared Org', 'org-model'), ('2', 'local', 'remove-oracle-org', 'Removal Unchanged Org', 'org-only'), ('3', 'foreign-org', 'remove-oracle-shared', 'Removal Foreign Org', 'foreign-org-model')) AS fixture(seed, org, provider, name, model) ON CONFLICT (org_id, provider_id) DO NOTHING; INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, created_at, updated_at) SELECT ('e2000000-0000-4000-8000-00000000000' || seed)::uuid, org, member, member, provider, name, 'https://fixture.example.invalid/v1', json_build_array(model), '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00' FROM (VALUES ('4', 'local', 'local', 'remove-oracle-shared', 'Removal Shared Personal', 'personal-model'), ('5', 'local', 'local', 'remove-oracle-personal', 'Removal Personal', 'personal-only'), ('6', 'local', 'peer-user', 'remove-oracle-shared', 'Removal Peer Shared', 'peer-shared-model'), ('7', 'local', 'peer-user', 'remove-oracle-peer', 'Removal Peer Only', 'peer-only-model'), ('8', 'foreign-org', 'local', 'remove-oracle-shared', 'Removal Foreign Personal', 'foreign-personal-model')) AS fixture(seed, org, member, provider, name, model) ON CONFLICT (org_id, user_id, provider_id) DO NOTHING; COMMIT;";

pub const PROVIDER_REMOVAL_DUMP_SQL: &str = "SELECT jsonb_agg(jsonb_build_array(org_id, user_id, provider_id, models) ORDER BY org_id, user_id, provider_id) FROM (SELECT id, org_id, NULL::text AS user_id, provider_id, models FROM custom_providers UNION ALL SELECT id, org_id, user_id, provider_id, models FROM user_custom_providers) AS providers WHERE id::text LIKE 'e2000000-0000-4000-8000-00000000000%';";

pub const PROVIDER_SAVE_RESET_SQL: &str = "BEGIN; DELETE FROM custom_providers WHERE provider_id LIKE 'save-oracle-%'; DELETE FROM user_custom_providers WHERE provider_id LIKE 'save-oracle-%'; INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at) VALUES ('e3000000-0000-4000-8000-000000000001', 'foreign-org', 'foreign-creator', 'save-oracle-foreign', 'Save Oracle Foreign', 'https://fixture.example.invalid/v1', '[\"foreign-model\"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'); INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, last_check, created_at, updated_at) VALUES ('e3000000-0000-4000-8000-000000000002', 'local', 'peer-user', 'peer-creator', 'save-oracle-peer', 'Save Oracle Peer', 'https://fixture.example.invalid/v1', '[\"peer-model\"]', NULL, '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'), ('e3000000-0000-4000-8000-000000000003', 'local', 'local', 'seed-creator', 'save-oracle-seeded', 'Save Oracle Seeded', 'https://fixture.example.invalid/v1', '[\"seed-model\"]', '{\"at\":\"2026-02-01T00:00:00.000Z\",\"ok\":true}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'); COMMIT;";

pub const PROVIDER_SAVE_DUMP_SQL: &str = "SELECT jsonb_agg(jsonb_build_object('org', org_id, 'user', user_id, 'creator', created_by, 'provider', provider_id, 'url', url, 'models', models, 'check', last_check, 'auth', auth_scheme, 'key', CASE WHEN api_key IS NULL THEN 'absent' WHEN api_key LIKE 'scarlett:factory-secret:v1:%' THEN 'encrypted' ELSE 'unsealed' END, 'headers', CASE WHEN headers IS NULL THEN 'absent' WHEN headers LIKE 'scarlett:factory-secret:v1:%' THEN 'encrypted' ELSE 'unsealed' END, 'edited', updated_at > created_at) ORDER BY org_id, user_id, provider_id) FROM (SELECT org_id, NULL::text AS user_id, created_by, provider_id, url, models, api_key, auth_scheme, headers, last_check, created_at, updated_at FROM custom_providers UNION ALL SELECT org_id, user_id, created_by, provider_id, url, models, api_key, auth_scheme, headers, last_check, created_at, updated_at FROM user_custom_providers) AS providers WHERE provider_id LIKE 'save-oracle-%';";

pub fn cmd_project_delete_reset(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err("usage: parity-ops project-delete-reset SCENARIO".to_string());
    }
    let scenario = &args[0];
    let db = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL env var required".to_string())?;
    let root = parity_root()?;
    run_psql_sql(
        &db,
        "DROP TRIGGER IF EXISTS scarlett_delete_replay ON factory_projects;",
    )?;
    let base_fixture = root.join("sql/project-delete-fixtures.sql");
    if base_fixture.is_file() {
        run_psql_file(&db, &base_fixture)?;
    }
    if scenario.starts_with("with-sessions") {
        let sess_fixture = root.join("sql/project-delete-session-fixtures.sql");
        if sess_fixture.is_file() {
            run_psql_file(&db, &sess_fixture)?;
        }
    }
    if scenario == "late-failure" || scenario == "with-sessions-late-failure" {
        run_psql_sql(&db, &project_delete_late_failure_sql())?;
    }
    Ok(())
}

pub fn cmd_project_patch_effects(args: &[String]) -> Result<(), String> {
    let pg_port = env_u16("SCARLETT_PARITY_PG_PORT", 54339)?;
    let expected_db = format!(
        "postgres://factory:factory@127.0.0.1:{pg_port}/{}",
        db_name()
    );
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only("project-patch-effects")?;
    let mode = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| "usage: parity-ops project-patch-effects reset|dump".to_string())?;
    match mode {
        "reset" => {
            let root = parity_root()?;
            run_psql_file(&expected_db, &root.join("project-storage-fixtures.sql"))?;
            run_psql_sql(&expected_db, PROJECT_PATCH_TRIGGER_SQL)?;
            Ok(())
        }
        "dump" => {
            let out = run_psql_sql(&expected_db, PROJECT_PATCH_DUMP_SQL)?;
            println!("{out}");
            Ok(())
        }
        _ => Err("usage: parity-ops project-patch-effects reset|dump".to_string()),
    }
}

fn run_provider_effects(
    name: &str,
    reset_sql: &str,
    dump_sql: &str,
    args: &[String],
) -> Result<(), String> {
    let expected_db = format!("postgres://factory:factory@127.0.0.1:54339/{}", db_name());
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only(name)?;
    let mode = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| format!("usage: parity-ops {name} reset|dump"))?;
    match mode {
        "reset" => {
            run_psql_sql(&expected_db, reset_sql)?;
            Ok(())
        }
        "dump" => {
            let out = run_psql_sql(&expected_db, dump_sql)?;
            println!("{out}");
            Ok(())
        }
        _ => Err(format!("usage: parity-ops {name} reset|dump")),
    }
}

pub fn cmd_provider_check_effects(args: &[String]) -> Result<(), String> {
    run_provider_effects(
        "provider-check-effects",
        PROVIDER_CHECK_RESET_SQL,
        PROVIDER_CHECK_DUMP_SQL,
        args,
    )
}

pub fn cmd_provider_removal_effects(args: &[String]) -> Result<(), String> {
    run_provider_effects(
        "provider-removal-effects",
        PROVIDER_REMOVAL_RESET_SQL,
        PROVIDER_REMOVAL_DUMP_SQL,
        args,
    )
}

pub fn cmd_provider_save_effects(args: &[String]) -> Result<(), String> {
    run_provider_effects(
        "provider-save-effects",
        PROVIDER_SAVE_RESET_SQL,
        PROVIDER_SAVE_DUMP_SQL,
        args,
    )
}
