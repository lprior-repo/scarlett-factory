//! Shared restore-state fence primitives for the changes-feed installs
//! (trace and signal).
//!
//! The fence answers one question on every probe: is the live schema a
//! genuinely ready capture, a pristine base that can be installed, a genuine
//! legacy v1 that can be completed, or an inconsistent state that must fail
//! closed? It never repairs silently: a mismatch is surfaced as
//! `sqlx::Error::Protocol` to the caller.
//!
//! Catalog-only probes: every query reads `pg_trigger`, `pg_class`,
//! `pg_namespace`, `pg_depend`, `pg_proc`, `pg_attribute`, and the feed's own
//! ledger/outbox tables. Reading the ledger takes an ACCESS SHARE lock on it
//! for the duration of each probe statement (documented in the per-feed
//! modules); the base capture table is never writer-locked on a ready probe.
//!
//! Trigger signature contract (both feeds):
//!   - enabled only ('O'), not internal,
//!   - row-level AFTER INSERT OR UPDATE OR DELETE, i.e. `tgtype = 29`
//!     (0b11101 = ROW | INSERT | UPDATE | DELETE, BEFORE bit clear),
//!   - no UPDATE OF column list (`tgattr = '{}'`),
//!   - no WHEN filter (`tgqual IS NULL`),
//!   - no trigger arguments (`tgnargs = 0`),
//!   - the trigger must depend on the exact expected function OID via
//!     `pg_depend` (`refclassid = pg_proc`).
//!
//! Function source contract: `pg_proc.prosrc` is compared canonically
//! (whitespace runs collapsed, ends trimmed) against the compiled install SQL
//! body, and for genuine legacy v1 trace state also against the trusted v1
//! body fixture below. `pg_get_triggerdef` formatting is deliberately never
//! parsed.
//!
//! Legacy v1 trace fixture source: `git show
//! e358a7bd4:rust/parity/factory-observability-trace-changes.sql`, function
//! `public.scarlett_span_changes_audit`. Kept verbatim (minus dollar quotes).

/// Exact `pg_trigger.tgtype` value for: enabled row-level AFTER
/// INSERT OR UPDATE OR DELETE with no UPDATE OF list, no WHEN, no args.
pub(crate) const EXPECTED_TGTYPE: i32 = 29;

/// Trusted legacy v1 trigger body for `public.scarlett_span_changes_audit`,
/// as created by commit e358a7bd4. Compared canonically against `prosrc`
/// only while the trace ledger holds exactly version {1}. Trace-only, so the
/// signal feed's copy of this module never references it.
#[allow(dead_code)]
pub(crate) const TRACE_LEGACY_V1_FUNCTION_BODY: &str = r#"
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- Root removed: emit the OLD root key. Child-only deletes emit nothing.
        IF OLD."parentSpanId" IS NULL THEN
            INSERT INTO public.scarlett_span_changes (trace_id, span_id)
            VALUES (OLD."traceId", OLD."spanId");
        END IF;
        RETURN OLD;
    END IF;

    -- Live root after the write: emit the NEW key. Covers plain inserts,
    -- child-to-root promotion, and root rekeys (NEW is logged once here).
    IF NEW."parentSpanId" IS NULL THEN
        INSERT INTO public.scarlett_span_changes (trace_id, span_id)
        VALUES (NEW."traceId", NEW."spanId");
    END IF;

    -- Root lost by this update: demotion (root -> child) or rekey (root key
    -- changed). Same-key root updates (e.g. guarded end updates) emit only NEW.
    IF TG_OP = 'UPDATE' THEN
        IF OLD."parentSpanId" IS NULL
           AND (NEW."parentSpanId" IS NOT NULL
                OR OLD."traceId" IS DISTINCT FROM NEW."traceId"
                OR OLD."spanId" IS DISTINCT FROM NEW."spanId") THEN
            INSERT INTO public.scarlett_span_changes (trace_id, span_id)
            VALUES (OLD."traceId", OLD."spanId");
        END IF;
    END IF;

    RETURN NEW;
END;
"#;

/// Collapse whitespace runs to single spaces and trim, so `prosrc` stored by
/// PostgreSQL can be compared against SQL text embedded in the repo without
/// depending on exact indentation or dollar-quote placement.
pub(crate) fn canonicalize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out.trim().to_owned()
}

/// Extract the trigger body between the first `AS $$` and the following
/// closing `$$` of a single-function install script. Returns `None` when the
/// script shape is unexpected, which callers treat as a hard fence failure.
pub(crate) fn compiled_function_body(install_sql: &str) -> Option<String> {
    let anchor = "AS $$";
    let start = install_sql.find(anchor)? + anchor.len();
    let rest = install_sql.get(start..)?;
    let end = rest.find("$$")?;
    let body = rest.get(..end)?;
    Some(body.to_owned())
}
